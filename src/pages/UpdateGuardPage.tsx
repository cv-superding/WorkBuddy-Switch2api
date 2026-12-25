import { t } from "@/lib/i18n";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Archive,
  Ban,
  CheckCircle2,
  FolderOpen,
  Loader2,
  Package,
  RefreshCw,
  ShieldCheck,
} from "lucide-react";
import { toast } from "sonner";

import { Alert, AlertDescription } from "@/components/ui/alert";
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
import { Switch } from "@/components/ui/switch";
import * as api from "@/lib/api";
import type { UpdateGuardActionResult, UpdateGuardInstall, UpdateGuardStatus } from "@/lib/types";
import { cn } from "@/lib/utils";

// 用户设置优先；与生效值冲突时，不能断言启动开关已经打开或关闭。
function startupSetting({ startupUpdate, userFlag }: UpdateGuardInstall) {
  return userFlag == null || userFlag === startupUpdate ? startupUpdate : null;
}

// 旧后端可能漏算某一层，不能只看 disabled 或写入请求的目标值。
function guardState(s: UpdateGuardStatus) {
  const sourceBlocked = Boolean(s.blackhole && s.envValue?.trim() === s.blackhole);
  const startupOff = s.installs.length > 0 && s.installsNeedingPatch === 0 &&
    s.installs.every((i) => startupSetting(i) === false);
  const startupOn = s.installs.length > 0 && s.installs.every((i) => startupSetting(i) === true);
  const complete = s.supported && s.disabled && sourceBlocked && startupOff &&
    s.cacheFrozen && s.cacheActive === false;
  const partial = s.supported && !complete && (
    s.disabled || sourceBlocked || s.cacheFrozen || s.installs.some((i) => i.startupUpdate === false || i.userFlag === false)
  );
  // 恢复不会还原已隔离的包，也不会清理待处理的包。
  const restored = s.supported && s.disabled === false && s.envValue === null && s.cacheFrozen === false && startupOn;
  return { sourceBlocked, startupOff, startupOn, complete, partial, restored };
}

/** 一个安装目录的卡片：身份 / 版本 / 目录里的 exe / 身份不符的提醒。 */
function InstallRow({ info }: { info: UpdateGuardInstall }) {
  const overseas = info.isOversea;
  const startup = startupSetting(info);
  return (
    <div className="py-3">
      <div className="flex items-center gap-2">
        <span className="text-[13px] font-medium leading-5">{info.label}</span>
        <Badge
          variant="secondary"
          className={cn(
            "h-5 border-0 px-1.5 text-[11px]",
            overseas === true && "bg-violet-50 text-violet-700",
            overseas === false && "bg-sky-50 text-sky-700",
          )}
        >
          {overseas == null ? t("身份未知") : overseas ? t("国际版身份") : t("国内版身份")}
        </Badge>
        {info.version && (
          <span className="text-[11px] tabular-nums text-muted-foreground">{info.version}</span>
        )}
      </div>
      <div className="mt-1 break-all font-mono text-[11px] text-muted-foreground">{info.dir}</div>
      <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-muted-foreground">
        {info.dataDirName && (
          <span>
            {t("数据目录")} <code className="rounded bg-muted px-1">{info.dataDirName}</code>
          </span>
        )}
        {info.exes.length > 0 && (
          <span>
            {t("启动器")} <code className="rounded bg-muted px-1">{info.exes.join(" / ")}</code>
          </span>
        )}
        <span className={startup === false ? "text-emerald-700" : "text-amber-700"}>
          {startup === false ? t("启动静默更新：已关闭")
            : startup === true ? t("启动静默更新：已开启") : t("启动静默更新：未知")}
          {info.userFlag != null && (
            <span className="text-muted-foreground/70">{t("（用户设置）")}</span>
          )}
        </span>
      </div>
      {info.warning && (
        <div className="mt-2 flex items-start gap-1.5 rounded-md border border-amber-200 bg-amber-50/70 px-2.5 py-2 text-[11px] leading-5 text-amber-800">
          <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
          <span>{info.warning}</span>
        </div>
      )}
    </div>
  );
}

export default function UpdateGuardPage() {
  const demo = api.isDemoMode();
  const [status, setStatus] = useState<UpdateGuardStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** 开启前的确认弹窗（要改注册表，值得先讲清楚）。 */
  const [confirmOpen, setConfirmOpen] = useState(false);
  // 新读取可以替代旧读取；写入与读取互斥，也要挡住 React 提交前的连点。
  const active = useRef<{ write: boolean } | null>(null);

  const load = useCallback(async () => {
    if (active.current?.write) return;
    const request = { write: false };
    active.current = request;
    setLoading(true);
    setError(null);
    try {
      const next = await api.updateGuardStatus();
      if (active.current === request) setStatus(next);
    } catch (e) {
      if (active.current !== request) return;
      setStatus(null);
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (active.current === request) {
        active.current = null;
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    void load();
    return () => { active.current = null; };
  }, [load]);

  const guard = status && guardState(status);
  const disabled = guard?.complete ?? false;
  const locked = loading || busy || demo || !status?.supported;
  const desktop = api.isDesktop() && !api.isWebui();
  const cacheActive = status?.cacheActive ?? false;
  const installs = useMemo(() => status?.installs ?? [], [status]);
  /** 身份与目录名对不上的安装 —— 也就是「国内版快捷方式跑出国际版」这种。 */
  const suspicious = useMemo(() => installs.filter((i) => i.warning), [installs]);

  async function runAction(
    execute: () => Promise<UpdateGuardActionResult>,
    matches: (next: UpdateGuardStatus) => boolean,
    warning: string,
  ) {
    if (locked || active.current) return;
    const request = { write: true };
    active.current = request;
    setBusy(true);
    setError(null);
    try {
      const r = await execute();
      if (active.current !== request) return;
      setStatus(r.status ?? null);
      // ok 只表示命令已返回。即使部分写入失败，也展示这次读回的实际状态。
      if (!r.ok || r.patchErrors?.length || !r.status?.supported || !matches(r.status)) {
        toast.warning(warning, { description: r.patchErrors?.join("；") || t("请刷新并核对各项状态。") });
        return;
      }
      return r;
    } catch (e) {
      if (active.current !== request) return;
      setStatus(null);
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (active.current === request) {
        active.current = null;
        setBusy(false);
      }
    }
  }

  async function apply(enable: boolean) {
    const result = await runAction(
      () => api.updateGuardSet(enable, enable), // 只在开启防护时隔离更新包
      (next) => enable ? guardState(next).complete : guardState(next).restored,
      enable ? t("未能确认防护已完整开启") : t("未能确认自动更新已恢复"),
    );
    if (!result) return;
    toast.success(enable ? t("已开启更新防护") : t("已恢复自动更新"), {
      description: t("请完全退出受影响的客户端，再按需启动目标客户端。"),
    });
  }

  async function clearCache() {
    if (!cacheActive) return;
    const r = await runAction(
      api.updateGuardClearCache,
      (next) => next.cacheActive === false && (!status?.cacheFrozen || next.cacheFrozen),
      t("未能确认更新包隔离和目录状态"),
    );
    if (!r) return;
    if (r.quarantined.length) {
      toast.success(t("已隔离 {p0} 个更新包", { p0: r.quarantined.length }));
    } else {
      toast.message(t("缓存里没有待处理的更新包"));
    }
  }

  async function openCacheDir() {
    if (!status || !desktop) return;
    if (demo) {
      toast.message(t("演示模式不打开目录"), { description: status.cacheDirs.join("\n") });
      return;
    }
    try {
      // 两个暂存目录都打开 —— 哪个里面有包就打开哪个最省事。
      for (const d of status.cacheDirs) {
        await api.cacheMoveOpen(d);
      }
    } catch (e) {
      toast.error(t("打不开这个目录"), { description: e instanceof Error ? e.message : String(e) });
    }
  }

  async function toggleFrozen(freeze: boolean) {
    const result = await runAction(
      () => api.updateGuardSetFrozen(freeze),
      (next) => next.cacheFrozen === freeze,
      t("暂存目录的冻结状态未按预期更改"),
    );
    if (result) toast.success(freeze ? t("已冻结更新暂存目录") : t("已解冻更新暂存目录"));
  }

  const header = (
    <header>
      <div className="flex items-center justify-between gap-3">
        <h1 className="text-[28px] font-semibold tracking-tight">{t("更新防护")}</h1>
        {status && (
          <Button size="sm" variant="outline" disabled={loading || busy} onClick={() => void load()}>
            <RefreshCw className={cn("size-3.5", loading && "animate-spin")} />
            {t("刷新")}
          </Button>
        )}
      </div>
      <p className="mt-2 text-sm leading-6 text-muted-foreground">
        {t("国内版和国际版共用更新缓存，一个版本可能在启动时安装另一个版本下载的包。请勿同时运行两个版本。")}
      </p>
      {status?.supported && (
        <p className="mt-2 text-sm leading-6 text-muted-foreground">
          <span className="font-medium text-foreground">{t("临时更新（仅 Windows）：")}</span>
          {t("先关闭防护（部分防护时点「恢复自动更新」）。确认恢复后，完全退出所有受影响的客户端，再只重启目标客户端进行更新。更新完成后回到本页重新开启防护。")}
        </p>
      )}
    </header>
  );

  return (
    <div className="mx-auto min-w-0 w-full max-w-[1180px] space-y-4 px-4 py-6 sm:px-8 sm:py-9">
      {header}

      {error && (
        <Alert variant="destructive">
          <AlertDescription className="break-all">
            {error}
            <Button size="sm" variant="outline" disabled={loading || busy} onClick={() => void load()}>{t("重试读取")}</Button>
          </AlertDescription>
        </Alert>
      )}

      {status && !status.supported && (
        <Alert>
          <AlertDescription>{status.platformNote || t("更新防护仅支持 Windows。")}</AlertDescription>
        </Alert>
      )}

      {/* ---------------------------------------------------------- 总开关 */}
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardContent className="p-5">
          <div className="flex items-start justify-between gap-4">
            <div className="flex min-w-0 items-start gap-3">
              {disabled ? (
                <ShieldCheck className="mt-0.5 size-5 shrink-0 text-emerald-600" />
              ) : guard?.partial ? (
                <AlertTriangle className="mt-0.5 size-5 shrink-0 text-amber-600" />
              ) : (
                <Ban className="mt-0.5 size-5 shrink-0 text-muted-foreground" />
              )}
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-base font-semibold tracking-tight">{t("禁止 WorkBuddy 自动更新")}</h2>
                  <Badge
                    variant="secondary"
                    className={cn(
                      "h-5 border-0 px-1.5 text-[11px]",
                      disabled && "bg-emerald-50 text-emerald-700",
                      guard?.partial && "bg-amber-50 text-amber-700",
                    )}
                  >
                    {!status ? (loading ? t("正在读取状态…") : t("状态未知"))
                      : !status.supported ? t("暂不支持")
                      : disabled ? t("已启用防护") : guard?.partial ? t("部分防护") : t("未启用")}
                  </Badge>
                </div>
                <p className="mt-1 text-xs leading-5 text-muted-foreground">
                  {disabled
                    ? t("退出 Switch 不会撤销防护。升级或重装 WorkBuddy 后，请刷新核对。")
                    : t("开启后将拦截更新源、关闭各安装的启动静默更新、隔离已下载的包并冻结暂存目录。")}
                </p>
                {guard?.partial && (
                  <div className="mt-3 flex flex-wrap items-center gap-2">
                    <Button size="sm" disabled={locked} onClick={() => setConfirmOpen(true)}>
                      <ShieldCheck className="size-3.5" />
                      {t("一键补齐")}
                    </Button>
                    <Button size="sm" variant="outline" disabled={locked} onClick={() => void apply(false)}>
                      {t("恢复自动更新")}
                    </Button>
                  </div>
                )}
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-3">
              {busy && <Loader2 className="size-3.5 animate-spin text-muted-foreground" />}
              <Switch
                checked={disabled}
                disabled={locked}
                onCheckedChange={(next) => {
                  if (locked || active.current) return;
                  if (next) setConfirmOpen(true);
                  else void apply(false);
                }}
                aria-label={t("禁止 WorkBuddy 自动更新")}
              />
            </div>
          </div>

          {status?.supported && (
            <div className="mt-4 flex flex-wrap items-center gap-x-4 gap-y-1.5 border-t border-border/50 pt-3 text-xs text-muted-foreground">
              <code className="break-all rounded bg-muted px-1">
                {status.envName} = {status.envValue ?? t("（未设置）")}
              </code>
              <span className={cn("flex items-center gap-1", guard?.sourceBlocked && "text-emerald-700")}>
                {guard?.sourceBlocked && <CheckCircle2 className="size-3.5" />}
                {guard?.sourceBlocked ? t("更新源已指向黑洞") : t("更新源未指向黑洞")}
              </span>
              <span>
                {!installs.length ? t("未检测到 WorkBuddy 安装，无法确认启动设置。")
                  : guard?.startupOff ? t("所有安装都关掉了启动静默更新")
                  : guard?.startupOn ? t("启动静默更新：已开启") : t("启动静默更新：未全部确认关闭")}
              </span>
            </div>
          )}

          {status?.supported && status.running.length > 0 && (
            <p className="mt-3 rounded-lg bg-muted/50 px-3 py-2 text-xs leading-5 text-muted-foreground">
              {t("正在运行：{p0}。已启动的进程不会自动读取新的环境变量。", { p0: status.running.join(" / ") })}
            </p>
          )}
        </CardContent>
      </Card>

      {/* ---------------------------------------------------------- 更新缓存 */}
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardContent className="p-5">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <Package className="size-4 text-muted-foreground" />
                <h2 className="text-base font-semibold tracking-tight">{t("共用的更新缓存")}</h2>
                {status?.supported && (
                  <Badge
                    variant="secondary"
                    className={cn(
                      "h-5 border-0 px-1.5 text-[11px]",
                      cacheActive ? "bg-amber-50 text-amber-700" : "bg-muted text-muted-foreground",
                    )}
                  >
                    {cacheActive ? t("有待处理的包") : t("无待处理的包")}
                  </Badge>
                )}
                {status?.supported && (
                  <Badge
                    variant="secondary"
                    className={cn(
                      "h-5 border-0 px-1.5 text-[11px]",
                      status.cacheFrozen
                        ? "bg-emerald-50 text-emerald-700"
                        : "bg-muted text-muted-foreground",
                    )}
                  >
                    {status.cacheFrozen ? t("已冻结") : t("未冻结")}
                  </Badge>
                )}
              </div>
              <div className="mt-1 space-y-0.5">
                {(status?.cacheDirs ?? []).map((d) => (
                  <div key={d} className="break-all font-mono text-[11px] text-muted-foreground">
                    {d}
                  </div>
                ))}
                {!status?.cacheDirs.length && (
                  <div className="font-mono text-[11px] text-muted-foreground">—</div>
                )}
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <Button
                size="sm"
                variant="ghost"
                className="text-[11px] font-normal text-muted-foreground"
                onClick={() => void openCacheDir()}
                disabled={!status || !desktop}
                title={desktop ? t("在资源管理器里打开") : t("打开本地目录仅支持桌面端")}
              >
                <FolderOpen className="size-3.5" />
                {t("打开")}
              </Button>
              <Button
                size="sm"
                variant="outline"
                onClick={() => void clearCache()}
                disabled={locked || !cacheActive}
                title={t("把已下载的安装包改名隔离，不会删除文件")}
              >
                <Archive className="size-3.5" />
                {t("隔离已下载的包")}
              </Button>
              <Button
                size="sm"
                variant={status?.cacheFrozen ? "ghost" : "outline"}
                onClick={() => void toggleFrozen(!(status?.cacheFrozen ?? false))}
                disabled={locked}
                title={t("只更改暂存目录的写入限制，不改变更新源和启动设置。")}
              >
                {status?.cacheFrozen ? t("解冻") : t("冻结目录")}
              </Button>
            </div>
          </div>

          {!desktop && <p className="mt-2 text-xs text-muted-foreground">{t("打开本地目录仅支持桌面端")}</p>}
          <p className="mt-2 text-xs leading-5 text-muted-foreground">
            {t("隔离只会重命名已下载的包，不会删除文件或释放空间。冻结会限制新包写入，不会隔离已有的包。")}
          </p>

          {status && status.cacheFiles.length > 0 && (
            <div className="mt-3 divide-y divide-border/40 rounded-lg border border-border/60">
              {status.cacheFiles.map((f) => {
                const quarantined = f.name.includes(".disabled-") || f.name.includes(".quarantine-");
                // 只显示最后两级，够区分是哪个暂存目录了
                const dirTail = f.dir.split("\\").slice(-2).join("\\");
                return (
                  <div key={`${f.dir}|${f.name}`} className="flex items-center gap-3 px-3 py-2">
                    <span
                      className={cn(
                        "size-1.5 shrink-0 rounded-full",
                        quarantined ? "bg-muted-foreground/40" : "bg-amber-500",
                      )}
                      aria-hidden="true"
                    />
                    <div className="min-w-0 flex-1">
                      <div
                        className={cn(
                          "truncate font-mono text-[11px]",
                          quarantined && "text-muted-foreground line-through",
                        )}
                      >
                        {f.name}
                      </div>
                      <div className="truncate font-mono text-[11px] text-muted-foreground/70">
                        {dirTail}
                      </div>
                      <div className="text-[11px] text-muted-foreground">{f.modified}</div>
                    </div>
                    <span className="shrink-0 text-[11px] tabular-nums text-muted-foreground">
                      {f.sizeText}
                    </span>
                  </div>
                );
              })}
              <div className="flex items-center justify-between px-3 py-2 text-[11px] text-muted-foreground">
                <span>{t("合计")}</span>
                <span className="tabular-nums">{status.cacheText}</span>
              </div>
            </div>
          )}

          {status?.supported && status.cacheFiles.length === 0 && cacheActive && (
            <p className="mt-3 rounded-lg border border-amber-200 bg-amber-50/70 px-3 py-2 text-xs text-amber-800">
              {t("检测到待处理的更新包，但未获取文件清单。请刷新确认。")}
            </p>
          )}
        </CardContent>
      </Card>

      {/* ---------------------------------------------------------- 安装状态 */}
      {installs.length > 0 && (
        <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
          <CardContent className="p-5">
            <div className="flex items-center gap-2">
              <h2 className="text-base font-semibold tracking-tight">{t("安装目录的身份")}</h2>
              {suspicious.length > 0 && (
                <Badge variant="secondary" className="h-5 border-0 bg-amber-50 px-1.5 text-[11px] text-amber-700">
                  {t("{p0} 处可疑", { p0: suspicious.length })}
                </Badge>
              )}
            </div>
            <p className="mt-1 text-xs leading-5 text-muted-foreground">
              {t("版本身份以安装配置为准，目录名和启动器名称不一定与之相符。")}
            </p>
            <div className="mt-2 divide-y divide-border/40">
              {installs.map((i) => (
                <InstallRow key={i.dir} info={i} />
              ))}
            </div>
          </CardContent>
        </Card>
      )}

      {/* ---------------------------------------------------------- 开启确认 */}
      <Dialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{t("开启更新防护？")}</DialogTitle>
            <DialogDescription>
              {t("将设置用户级环境变量，修改检测到的各版本配置以关闭启动静默更新，隔离已下载的更新包并冻结共用暂存目录。")}
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-2 text-[13px] leading-6">
            <div className="rounded-lg bg-muted/50 p-3 font-mono text-[11px] leading-5">
              {status?.envName} = {status?.blackhole}
            </div>
            <p className="text-xs leading-5 text-muted-foreground">
              {t("两版共用此设置。关闭防护会移除该环境变量，不会还原已隔离的文件名。")}
            </p>
            {cacheActive && (
              <div className="flex items-start gap-2 rounded-lg border border-amber-200 bg-amber-50/70 p-3 text-xs leading-5 text-amber-800">
                <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
                <span>{t("检测到待处理的更新包，本次会一并改名隔离。")}</span>
              </div>
            )}
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setConfirmOpen(false)}>
              {t("取消")}
            </Button>
            <Button
              disabled={locked}
              onClick={() => {
                setConfirmOpen(false);
                void apply(true);
              }}
            >
              <ShieldCheck className="size-3.5" />
              {t("启用防护")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {!status && loading && (
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          <RefreshCw className="size-3.5 animate-spin" />
          {t("正在读取状态…")}
        </div>
      )}
    </div>
  );
}
