import { useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle, CheckCircle2, CircleDashed, CircleHelp, Copy, Database,
  ExternalLink, FileText, Folder, Terminal, Info, Laptop, Monitor, Network,
  Package, RefreshCw, ShieldCheck, Stethoscope, UsersRound, type LucideIcon,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import { Switch } from "@/components/ui/switch";
import { isDemoMode, isDesktop, isWebui } from "@/lib/api";
import { copyToClipboard } from "@/lib/clipboard";
import {
  checkIds, checkNames, diagnosticReport, runDiagnostics, statusNames,
  type Check, type CheckId, type Checks, type DiagnosticHost,
} from "@/lib/diagnostics";
import { t } from "@/lib/i18n";
import { GITHUB_REPOSITORY_URL, openReleaseUrl } from "@/lib/update";
import { cn } from "@/lib/utils";
import { useAccountsStore } from "@/stores/accounts";

const icons: Record<CheckId, LucideIcon> = {
  system: Laptop, app: Package, client: Monitor, accounts: UsersRound, store: Folder,
  domesticDb: Database, internationalDb: Database, githubCli: Terminal, githubApi: Network,
};
const tones = {
  ok: [CheckCircle2, "text-primary"],
  attention: [AlertTriangle, "text-amber-700 dark:text-amber-400"],
  info: [Info, "text-muted-foreground"],
  unknown: [CircleHelp, "text-muted-foreground"],
} as const;

function CheckRow({ id, check, busy }: { id: CheckId; check?: Check; busy: boolean }) {
  const Icon = icons[id];
  const [Status, color] = check ? tones[check.status] : [CircleDashed, "text-muted-foreground"];
  return (
    <li className="grid grid-cols-[auto_1fr_auto] items-center gap-x-3 gap-y-1 px-4 py-3 sm:px-5 lg:grid-cols-[auto_13rem_1fr_auto]">
      <Icon aria-hidden className="size-4 text-muted-foreground" />
      <span className="text-sm font-medium">{t(checkNames[id])}</span>
      {check && (
        <span className="col-span-2 col-start-2 row-start-2 text-[13px] leading-5 text-muted-foreground lg:col-span-1 lg:col-start-3 lg:row-start-1">
          {t(check.detail)} {check.value && <strong className="font-medium tabular-nums text-foreground">{check.value}</strong>}
          {id === "accounts" && (check.status === "attention" || check.status === "unknown") && !isDemoMode() && (
            <Link className="text-primary underline underline-offset-4" to="/accounts">{t("nav.accounts")}</Link>
          )}
        </span>
      )}
      <span className={cn("col-start-3 row-start-1 flex items-center justify-end gap-1.5 text-xs font-medium lg:col-start-4", color)}>
        <Status className="size-3.5 shrink-0" aria-hidden />
        {check ? t(statusNames[check.status]) : busy ? t("检查中") : t("待检查")}
      </span>
    </li>
  );
}

function ReportPreview({ checks }: { checks: Checks }) {
  const report = diagnosticReport(checks);
  const [feedback, setFeedback] = useState<"copied" | "copyFailed" | "openFailed">();
  const revision = useRef(0);
  async function perform(action: "copy" | "open") {
    const id = ++revision.current;
    setFeedback(undefined);
    try {
      if (action === "open") {
        await openReleaseUrl(GITHUB_REPOSITORY_URL + "/issues/new");
      } else {
        await copyToClipboard(report);
        if (id === revision.current) setFeedback("copied");
      }
    } catch {
      if (id === revision.current) setFeedback(action === "copy" ? "copyFailed" : "openFailed");
    }
  }
  return (
    <Dialog privacySafe onOpenChange={() => { revision.current++; setFeedback(undefined); }}>
      <DialogTrigger asChild>
        <Button variant="outline"><FileText aria-hidden />{t("预览报告")}</Button>
      </DialogTrigger>
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-[620px]">
        <DialogHeader>
          <DialogTitle>{t("诊断报告预览")}</DialogTitle>
          <DialogDescription>{t("报告不含账号标识、文件路径或日志。反馈时请手动粘贴需要的内容。")}</DialogDescription>
        </DialogHeader>
        <pre tabIndex={0} className="max-h-[45dvh] min-w-0 overflow-y-auto rounded-lg bg-muted p-4 font-sans text-sm leading-6 break-words whitespace-pre-wrap select-text">{report}</pre>
        {feedback && <p role={feedback === "copied" ? "status" : "alert"} className={cn("text-sm", feedback === "copied" ? "text-primary" : "text-destructive")}>
          {t(feedback === "copied" ? "已复制诊断报告" : feedback === "copyFailed" ? "无法写入剪贴板，请手动选取报告内容。" : "无法打开 GitHub 反馈页")}
        </p>}
        <DialogFooter className="flex-wrap">
          <Button variant="outline" onClick={() => void perform("open")}>
            <ExternalLink aria-hidden />{t("前往 GitHub 反馈")}
          </Button>
          <Button onClick={() => void perform("copy")}><Copy aria-hidden />{t("复制报告")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export default function DiagnosticsPage() {
  const host: DiagnosticHost = isDemoMode() ? "demo" : isDesktop() ? "desktop" : isWebui() ? "web" : "mobile";
  const [checks, setChecks] = useState<Checks>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [network, setNetwork] = useState(false);
  const active = useRef<AbortController | null>(null);
  useEffect(() => () => {
    active.current?.abort();
    active.current = null;
  }, []);

  async function run() {
    if (active.current) return;
    const controller = new AbortController();
    active.current = controller;
    setBusy(true);
    setFailed(false);
    setChecks(undefined);
    try {
      const result = await runDiagnostics(host, network, controller,
        () => invoke("get_environment_diagnostics"), useAccountsStore.getState);
      if (active.current === controller) setChecks(result);
    } catch {
      if (active.current === controller) setFailed(true);
    } finally {
      if (active.current === controller) {
        active.current = null;
        setBusy(false);
      }
    }
  }

  const all = Object.values(checks ?? {});
  const count = (status: Check["status"]) => all.filter(item => item.status === status).length;
  return (
    <div className="mx-auto w-full min-w-0 max-w-[1180px] space-y-5 px-4 py-6 sm:px-8 sm:py-9">
      <header>
        <h1 className="text-[28px] font-semibold tracking-tight">{t("环境诊断")}</h1>
        <p className="mt-2 text-sm leading-6 text-muted-foreground">{t("检查应用、账号与本地数据，帮助定位使用问题。诊断不会修改设置或上传报告。")}</p>
      </header>
      <Card className="gap-0 py-0">
        <div className="flex flex-wrap items-center justify-between gap-4 border-b bg-primary/[0.035] p-4 sm:p-5">
          <div role="status" className="flex min-w-0 items-center gap-3">
            <div className="grid size-10 shrink-0 place-items-center rounded-xl bg-primary/10 text-primary"><Stethoscope className="size-5" aria-hidden /></div>
            <div>
              <h2 className="font-semibold">{busy ? t("正在检查环境…") : checks ? t("检查完成") : t("准备检查 {count} 项", { count: checkIds.length })}</h2>
              <p className="mt-0.5 text-[13px] leading-5 text-muted-foreground tabular-nums">
                {host === "demo" ? t("演示模式仅预览流程，不读取本机数据，也不联网。")
                  : checks && !busy ? t("通过 {ok} · 需关注 {attention} · 提示 {info} · 未确认 {unknown}", { ok: count("ok"), attention: count("attention"), info: count("info"), unknown: count("unknown") })
                  : t("账号与客户端使用最近一次本地状态。")}
              </p>
            </div>
          </div>
          <div className="flex flex-wrap gap-2">
            {checks && !busy && <ReportPreview checks={checks} />}
            <Button disabled={busy} onClick={() => void run()}>
              {busy || checks ? <RefreshCw aria-hidden className={busy ? "motion-safe:animate-spin" : undefined} /> : <ShieldCheck aria-hidden />}
              {busy ? t("检查中") : checks ? t("重新检查") : t("一键诊断")}
            </Button>
          </div>
        </div>
        {failed && <p role="alert" className="border-b px-4 py-3 text-sm text-destructive sm:px-5">{t("检查未完成，请稍后重试。")}</p>}
        {host !== "demo" && <div className="flex items-center justify-between gap-4 border-b px-4 py-3 sm:px-5">
          <label htmlFor="diagnostic-network" className="cursor-pointer text-sm font-medium">
            {t("同时检查网络连接")}
            <span className="mt-0.5 block text-[13px] font-normal text-muted-foreground">{t("检查时向 api.github.com 发送一次匿名请求，不携带账号信息。")}</span>
          </label>
          <Switch id="diagnostic-network" checked={network} onCheckedChange={setNetwork} disabled={busy} />
        </div>}
        <ul aria-busy={busy} className="divide-y">
          {checkIds.map(id => <CheckRow key={id} id={id} check={busy ? undefined : checks?.[id]} busy={busy} />)}
        </ul>
      </Card>
    </div>
  );
}
