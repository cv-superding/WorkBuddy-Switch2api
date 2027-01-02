import { useEffect, useRef, useState } from "react";
import { ArrowUpCircle, Check, Download, Loader2, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { UpdateDownloadProgress, UpdateInstallDialog, UpdateReleaseNotes } from "@/components/update-install-dialog";
import * as api from "@/lib/api";
import { demoModeEnabled } from "@/lib/demo-mode";
import { t } from "@/lib/i18n";
import { subscribeWorkbuddyRefresh } from "@/lib/use-workbuddy-status-refresh";
import { downloadPercent, updateBusy } from "@/lib/update-manager";
import { cn } from "@/lib/utils";
import { updateStore, useUpdate } from "@/stores/update";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { readLastUpdateCheck, readUpdateSchedule, updateCheckDue, UPDATE_SCHEDULE_EVENT, UPDATE_SCHEDULE_KEY, type UpdateSchedule } from "@/lib/update-schedule";

const REMINDER_DELAY = 24 * 60 * 60 * 1000;
const reminders = new Map<string, number>();

function reminderKey(version?: string) {
  const normalized = version?.replace(/^v/, "");
  return normalized ? "wb-switch:update-remind:" + normalized : null;
}

function reminderDue(version?: string) {
  const key = reminderKey(version);
  if (!key) return false;
  let until = reminders.get(key) ?? 0;
  try {
    const saved = Number(localStorage.getItem(key));
    if (Number.isFinite(saved)) until = Math.max(until, saved);
  } catch { /* Memory remains available. */ }
  return Date.now() >= until;
}

function remindUpdate() {
  const state = updateStore.getState();
  if (state.info?.hasUpdate && state.phase === "idle" && !state.checking && !state.open && reminderDue(state.info.latest)) state.show();
}

function dismissUpdate(version?: string) {
  const state = updateStore.getState();
  // A close handler rendered for an older release cannot snooze a newer one.
  if (reminderKey(version) !== reminderKey(state.info?.latest)) return;
  const key = reminderKey(version);
  if (key) {
    const until = Date.now() + REMINDER_DELAY;
    reminders.set(key, until);
    try { localStorage.setItem(key, String(until)); } catch { /* Keep the session reminder. */ }
  }
  state.hide();
}

/** Mounted once outside the sidebar profile and route content. */
export function ApplicationUpdateHost() {
  const { info, phase, open, checking } = useUpdate();
  const active = useRef<AbortSignal | undefined>(undefined);
  const checkedThisRun = useRef(false);
  useEffect(() => {
    if (demoModeEnabled || !api.isDesktop()) return;
    function refresh(signal?: AbortSignal) {
      if (!signal) signal = active.current;
      if (!signal) return;
      if (signal.aborted) return;
      active.current = signal;
      const state = updateStore.getState();
      const lastChecked = Math.max(state.lastChecked ?? 0, readLastUpdateCheck());
      const retrying = state.checkError && readUpdateSchedule() !== "off" && Date.now() - (state.lastChecked ?? 0) >= 2 * 60_000;
      if (!state.checking && (retrying || updateCheckDue(readUpdateSchedule(), lastChecked, checkedThisRun.current))) {
        checkedThisRun.current = true;
        void state.check();
      }
      // Focus can resume with unchanged metadata, so remind in this callback too.
      remindUpdate();
    }
    const unsubscribe = subscribeWorkbuddyRefresh(refresh);
    const changed = () => { checkedThisRun.current = false; refresh(); };
    window.addEventListener(UPDATE_SCHEDULE_EVENT, changed);
    return () => { active.current = undefined; unsubscribe(); window.removeEventListener(UPDATE_SCHEDULE_EVENT, changed); };
  }, []);
  useEffect(() => {
    if (!demoModeEnabled && api.isDesktop() && active.current && !active.current.aborted) remindUpdate();
  }, [info, phase, open, checking]);
  return <UpdateInstallDialog onClose={() => dismissUpdate(info?.latest)} />;
}

export function UpdateScheduleSettings() {
  const [schedule, setSchedule] = useState(readUpdateSchedule);
  useEffect(() => {
    const sync = () => setSchedule(readUpdateSchedule());
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, []);
  function change(value: string) {
    try { localStorage.setItem(UPDATE_SCHEDULE_KEY, value); } catch { return; }
    setSchedule(value as UpdateSchedule);
    window.dispatchEvent(new Event(UPDATE_SCHEDULE_EVENT));
  }
  return <div className="flex flex-wrap items-center justify-between gap-3 border-b border-border/60 px-4 py-3 sm:px-5">
    <div className="min-w-0 flex-1"><label htmlFor="update-schedule" className="text-sm font-medium">{t("自动检查更新")}</label><p className="mt-1 text-xs text-muted-foreground">{t("默认每次启动时检查，也可以按天或按周检查。")}</p></div>
    <Select value={schedule} onValueChange={change}><SelectTrigger id="update-schedule" className="w-44"><SelectValue /></SelectTrigger><SelectContent>
      <SelectItem value="startup">{t("每次启动时")}</SelectItem><SelectItem value="daily">{t("每天一次")}</SelectItem><SelectItem value="weekly">{t("每周一次")}</SelectItem><SelectItem value="off">{t("关闭自动检查")}</SelectItem>
    </SelectContent></Select>
  </div>;
}

export function UpdateStatus({ collapsed = false }: { collapsed?: boolean }) {
  const state = useUpdate();
  const { phase, info, checking, received, total, checkError } = state;
  const downloading = phase === "downloading" || phase === "verifying";
  const ready = phase === "ready" || phase === "installed";
  const percent = downloadPercent(received, total);
  const available = Boolean(info?.hasUpdate);
  let label = t("检查更新");
  if (checking || phase === "checking") label = t("正在检查更新");
  if (available) label = t("新版 v{version}", { version: info?.latest?.replace(/^v/, "") });
  if (downloading) label = phase === "verifying" ? t("正在校验签名…") : t("下载更新 {progress}", { progress: percent === undefined ? "…" : percent + "%" });
  if (ready) label = phase === "installed" ? t("重启完成更新") : t("更新已准备好");
  if (phase === "installing") label = t("正在安装更新");
  if (phase === "error" || (checkError && !available)) label = t("更新失败，点击重试");
  return (
    <div className="mt-3 min-w-0 shrink-0 short-window:mt-1">
      <Button variant={available || ready ? "outline" : "ghost"} size="sm"
        className={cn("h-auto min-h-8 w-full min-w-0 justify-start whitespace-normal rounded-lg text-left text-xs", collapsed && "justify-center px-1", (available || ready) && "border-primary/25 bg-primary/5 text-primary")}
        title={label} aria-label={label}
        onClick={() => {
          const current = updateStore.getState();
          current.show();
          if (!current.info?.hasUpdate && !current.checking && !updateBusy(current.phase)) void current.check(current.proxy, true);
        }}>
        {updateBusy(phase) || checking ? <Loader2 className="motion-safe:animate-spin" aria-hidden /> : ready ? <Check aria-hidden /> : available ? <Download aria-hidden /> : <ArrowUpCircle aria-hidden />}
        {collapsed ? <span className="sr-only">{label}</span> : <span className="min-w-0 truncate">{label}</span>}
      </Button>
      {downloading && <div className={cn("mt-2 px-2", collapsed && "px-0")}><UpdateDownloadProgress compact={collapsed} /></div>}
    </div>
  );
}

export function UpdateSettings({ proxy }: { proxy: string }) {
  const state = useUpdate();
  const busy = updateBusy(state.phase) || state.phase === "ready" || state.phase === "installed";
  async function viewUpdate() {
    const current = updateStore.getState();
    if (updateBusy(current.phase) || current.phase === "ready" || current.phase === "installed") { current.show(); return; }
    const selectedProxy = proxy.trim();
    // Inspecting the release from settings also binds a changed draft proxy to it.
    if (current.proxy === undefined || current.proxy.trim() !== selectedProxy || current.checkError) {
      await current.check(selectedProxy, true);
      const checked = updateStore.getState();
      if (checked.checking || checked.checkError || checked.proxy?.trim() !== selectedProxy) return;
    }
    updateStore.getState().show();
  }
  return (
    <div className="min-w-0 space-y-3 px-4 py-4 sm:px-5">
      <div className="flex flex-wrap gap-2 [&>button]:h-auto [&>button]:min-h-8 [&>button]:max-w-full [&>button]:whitespace-normal">
        <Button size="sm" variant="outline" disabled={state.checking || busy} onClick={() => void state.check(proxy.trim(), true)}>
          <RefreshCw aria-hidden className={state.checking ? "motion-safe:animate-spin" : ""} />{t("settings.update.checkUpdate")}
        </Button>
        {(state.info?.hasUpdate || busy || state.phase === "error") && <Button size="sm" onClick={() => void viewUpdate()} disabled={state.checking}>
          <Download aria-hidden />{busy ? t("查看更新进度") : t("查看新版本")}
        </Button>}
      </div>
      {(state.checkError || state.error) && <p role="alert" className="break-words [overflow-wrap:anywhere] text-sm text-destructive">{state.checkError || state.error}</p>}
      {!state.checking && !state.checkError && state.info?.ok && <p role="status" className="break-words [overflow-wrap:anywhere] text-sm text-muted-foreground">{state.info.hasUpdate
        ? t("settings.update.newVersionDetail", { latest: state.info.latest, current: state.info.current })
        : t("settings.update.upToDate", { current: state.info.current })}</p>}
      {state.info?.hasUpdate && <UpdateReleaseNotes notes={state.info.notes} />}
      {(state.phase === "downloading" || state.phase === "verifying") && <UpdateDownloadProgress />}
    </div>
  );
}
