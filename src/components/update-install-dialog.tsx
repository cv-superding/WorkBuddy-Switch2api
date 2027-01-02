import { useEffect, useRef, useState } from "react";
import { Check, Download, ExternalLink, Loader2, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import * as api from "@/lib/api";
import { t } from "@/lib/i18n";
import { GITHUB_RELEASE_URL, openReleaseUrl } from "@/lib/update";
import { downloadPercent } from "@/lib/update-manager";
import { updateStore, useUpdate } from "@/stores/update";
import { usePrivacyMode } from "@/stores/privacy";

export function formatUpdateBytes(bytes: number) {
  const safeBytes = Number.isFinite(bytes) ? Math.max(0, bytes) : 0;
  return safeBytes < 1024 * 1024 ? Math.round(safeBytes / 1024) + " KB" : (safeBytes / 1024 / 1024).toFixed(1) + " MB";
}

export function UpdateDownloadProgress({ compact = false }: { compact?: boolean }) {
  const { received, total, phase } = useUpdate();
  const percent = downloadPercent(received, total);
  return (
    <div className="min-w-0 space-y-2">
      <div className={compact ? "sr-only" : "flex min-w-0 flex-wrap justify-between gap-x-3 gap-y-1 text-xs tabular-nums text-muted-foreground"}>
        <span>{formatUpdateBytes(received)}{total > 0 && " / " + formatUpdateBytes(total)}</span>
        <span>{phase === "verifying" ? t("正在校验签名…") : percent === undefined ? t("下载中…") : percent + "%"}</span>
      </div>
      <div role="progressbar" aria-label={t("下载更新包")} aria-valuemin={0} aria-valuemax={100}
        aria-valuenow={percent} aria-valuetext={phase === "verifying" ? t("正在校验签名…") : undefined}
        className="h-1.5 overflow-hidden rounded-full bg-primary/10">
        <div className="h-full origin-left rounded-full bg-primary motion-safe:transition-transform motion-safe:duration-200 motion-safe:ease-linear"
          style={{ transform: "scaleX(" + (percent === undefined ? 0.15 : percent / 100) + ")" }} />
      </div>
    </div>
  );
}

export function UpdateReleaseNotes({ notes }: { notes?: string }) {
  return (
    <section className="min-w-0 space-y-2">
      <h3 className="text-sm font-medium">{t("这个版本更新了什么")}</h3>
      {notes?.trim()
        ? <div className="max-h-56 min-w-0 overflow-y-auto overscroll-contain whitespace-pre-wrap break-words [overflow-wrap:anywhere] rounded-xl border bg-muted/25 p-4 text-sm leading-6 text-muted-foreground">{notes}</div>
        : <p className="break-words [overflow-wrap:anywhere] text-sm text-muted-foreground">{t("此版本未提供内置说明，可在发布页查看完整更新记录。")}</p>}
    </section>
  );
}

export function UpdateInstallDialog({ onClose }: { onClose: () => void }) {
  const state = useUpdate();
  const privacy = usePrivacyMode();
  const { info, phase, open, error, checkError, checking } = state;
  const [linkError, setLinkError] = useState<string | null>(null);
  const [restarting, setRestarting] = useState(false);
  const restartInFlight = useRef(false);
  const releaseInFlight = useRef(false);
  const releaseRequest = useRef(0);
  useEffect(() => {
    ++releaseRequest.current;
    setLinkError(null);
  }, [info?.latest, open]);
  const downloading = phase === "downloading" || phase === "verifying";
  const ready = phase === "ready";
  const locked = phase === "installing" || restarting;
  let title = info?.hasUpdate ? t("发现新版本 v{version}", { version: info.latest?.replace(/^v/, "") }) : t("检查应用更新");
  if (phase === "checking") title = t("正在准备下载");
  if (downloading) title = t("正在后台下载更新");
  if (ready) title = t("更新已准备好");
  if (phase === "installing") title = t("正在安装更新");
  if (phase === "installed") title = t("更新已安装");
  if (phase === "error") title = t("更新下载未完成");

  async function visitRelease() {
    if (releaseInFlight.current) return;
    releaseInFlight.current = true;
    const request = ++releaseRequest.current;
    setLinkError(null);
    try { await openReleaseUrl(info?.releaseUrl || GITHUB_RELEASE_URL); }
    catch (e) { if (request === releaseRequest.current) setLinkError(api.asError(e)); }
    finally { releaseInFlight.current = false; }
  }

  async function restart() {
    if (restartInFlight.current || updateStore.getState().phase !== "installed") return;
    restartInFlight.current = true;
    setLinkError(null);
    setRestarting(true);
    try { await api.relaunchApp(); }
    catch (e) { restartInFlight.current = false; setLinkError(api.asError(e)); setRestarting(false); }
  }

  function close() {
    if (restartInFlight.current || updateStore.getState().phase === "installing") return;
    onClose();
  }

  function download() {
    const current = updateStore.getState();
    if (current.checking || !current.info?.hasUpdate || (current.phase !== "idle" && current.phase !== "error")) return;
    void current.download();
  }

  function install() {
    const current = updateStore.getState();
    if (current.phase === "ready") void current.install();
  }

  return (
    <Dialog privacySafe open={open} onOpenChange={next => { if (!next) close(); }}>
      <DialogContent className="max-h-[90dvh] min-w-0 overflow-y-auto p-4 sm:max-w-lg sm:p-6" showCloseButton={!locked}>
        <DialogHeader>
          <div className="mb-2 grid size-10 place-items-center rounded-xl bg-primary/10 text-primary">
            {ready || phase === "installed" ? <Check aria-hidden className="size-5" /> : <Download aria-hidden className="size-5" />}
          </div>
          <DialogTitle className="break-words [overflow-wrap:anywhere] pr-6">{title}</DialogTitle>
          <DialogDescription className="break-words [overflow-wrap:anywhere]">
            {ready || phase === "installing" ? t("安装可能退出并重启应用，请先保存正在进行的工作。")
              : phase === "installed" ? t("重新启动应用以使用新版本。")
              : t("下载期间可继续使用应用，完成后由你选择安装时间。")}
          </DialogDescription>
        </DialogHeader>
        {info && <p className="break-words [overflow-wrap:anywhere] text-xs tabular-nums text-muted-foreground">
          {t("当前版本")} {info.current ? "v" + info.current.replace(/^v/, "") : "—"}
          {info.latest && <> <span className="px-2" aria-hidden>→</span> {"v" + info.latest.replace(/^v/, "")}</>}
        </p>}
        {downloading && <div className="rounded-xl border p-4"><UpdateDownloadProgress /></div>}
        {(phase === "checking" || checking || phase === "installing") && (
          <p role="status" className="flex items-center gap-2 text-sm text-muted-foreground"><Loader2 className="size-4 motion-safe:animate-spin" aria-hidden />
            {phase === "installing" ? t("正在启动安装程序…") : t("正在连接公开 Release 更新源…")}</p>
        )}
        {[...new Set([error, checkError, linkError].filter(Boolean).map(message => privacy ? t("更新失败，点击重试") : message))].map(message => <p key={message} role="alert" className="break-words [overflow-wrap:anywhere] rounded-lg border border-destructive/20 bg-destructive/5 p-3 text-sm text-destructive">{message}</p>)}
        {!checking && !checkError && info?.ok && !info.hasUpdate && <p role="status" className="text-sm text-muted-foreground">{t("当前已是最新版本")}</p>}
        <UpdateReleaseNotes notes={info?.notes} />
        {(downloading || ready || phase === "checking") && <p className="text-xs leading-5 text-muted-foreground">{t("可收起窗口继续使用。完全退出、重载界面或进入轻量模式后，需要重新下载。")}</p>}
        <DialogFooter className="flex-wrap gap-2 [&>button]:h-auto [&>button]:min-h-9 [&>button]:min-w-0 [&>button]:max-w-full [&>button]:whitespace-normal">
          <Button variant="ghost" onClick={() => void visitRelease()} disabled={locked}><ExternalLink aria-hidden />{t("查看发布页")}</Button>
          {!locked && <Button variant="outline" onClick={close}>{downloading || phase === "checking" ? t("收起并继续使用") : ready ? t("稍后安装") : phase === "installed" ? t("稍后重启") : info?.hasUpdate ? t("稍后提醒") : t("关闭")}</Button>}
          {phase === "idle" && info?.hasUpdate && <Button onClick={download} disabled={checking}><Download aria-hidden />{t("后台下载更新")}</Button>}
          {phase === "error" && <Button onClick={download} disabled={checking}><RefreshCw aria-hidden />{t("重新下载")}</Button>}
          {ready && <Button onClick={install}><Check aria-hidden />{t("立即安装")}</Button>}
          {phase === "installed" && <Button onClick={() => void restart()} disabled={restarting}><RefreshCw aria-hidden />{t("立即重启")}</Button>}
          {phase === "idle" && !info?.hasUpdate && <Button onClick={() => void state.check(state.proxy, true)} disabled={checking}><RefreshCw className={checking ? "motion-safe:animate-spin" : ""} aria-hidden />{t("检查更新")}</Button>}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
