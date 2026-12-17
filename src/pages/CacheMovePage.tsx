import { t } from "@/lib/i18n";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { listen } from "@tauri-apps/api/event";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  FolderOpen,
  HardDrive,
  Link2,
  Loader2,
  Play,
  Recycle,
  RefreshCw,
  RotateCcw,
  Trash2,
  XCircle,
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import * as api from "@/lib/api";
import type {
  CacheBackupItem,
  CacheMovePlan,
  CacheMoveProgress,
  CacheMoveResult,
  CacheMoveStep,
  CacheVerifyResult,
} from "@/lib/types";
import { cn } from "@/lib/utils";

/** 迁移阶段 → 中文。 */
const PHASE_LABEL: Record<string, string> = {
  scan: t("统计源目录"),
  copy: t("复制文件"),
  verify: t("校验副本"),
  link: t("建立联接"),
  rollback: t("回滚中"),
  done: t("完成"),
};

function ProgressBar({ percent }: { percent: number }) {
  return (
    <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
      <div
        className="h-full rounded-full bg-primary transition-[width] duration-300 ease-out"
        style={{ width: `${Math.min(100, Math.max(0, percent))}%` }}
      />
    </div>
  );
}

function StepRow({ step }: { step: CacheMoveStep }) {
  return (
    <div className="flex items-start gap-2 py-1.5">
      {step.ok ? (
        <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-emerald-600" />
      ) : (
        <XCircle className="mt-0.5 size-4 shrink-0 text-destructive" />
      )}
      <div className="min-w-0">
        <div className="text-[13px] font-medium leading-5">{step.name}</div>
        <div className="text-xs leading-5 text-muted-foreground break-all">{step.message}</div>
      </div>
    </div>
  );
}

/** 路径分隔符（模板串里写死会很难看，提出来）。 */
const SEP = "\\";

function fmtBytes(n: number): string {
  if (!n) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i += 1;
  }
  return `${v < 10 && i > 0 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

type Stage = "idle" | "running" | "done";

/**
 * 把「目标根目录」末尾重复的目录名去掉。
 *
 * 字段收的是**根目录**，最终落点 = 根 + 目录名。但用户很容易直接填落点本身
 * （填 `F:\WBcache\.workbuddy-ai` 就变成了 `F:\WBcache\.workbuddy-ai\.workbuddy-ai`）。
 * 末尾已经是同名目录时按落点理解，不再重复拼一次。
 */
function stripTrailingName(root: string, name: string): string {
  const r = root.trim().replace(/[\\/]+$/, "");
  const i = Math.max(r.lastIndexOf(SEP), r.lastIndexOf("/"));
  if (i < 0) return r;
  return r.slice(i + 1).toLowerCase() === name.toLowerCase() ? r.slice(0, i) || r : r;
}

export default function CacheMovePage() {
  // 演示模式走的是假数据，服务端与浏览器都没有真实的目录可扫：
  // 前者没有系统命令，后者没有文件系统权限。演示模式下照常渲染，方便截图与预览。
  const [params] = useSearchParams();
  /** `?split=1`：把各国目录摊到不同的盘上（截图 / 演示用，和迁移页 ?tab= 一个约定）。 */
  const forceSplit = params.get("split") === "1";
  /**
   * `?only=.workbuddy-ai`：只勾选列出的目录（逗号分隔的目录名）。
   * `?custom=F:\WBcache\.workbuddy-ai`：给勾中的目录铺一个单独路径。
   * 两个都是截图 / 演示用 —— 要展示「只迁国际版、且单独指定位置」这种状态。
   */
  const onlyParam = params.get("only");
  const customParam = params.get("custom");
  const onlySet = useMemo(
    () =>
      onlyParam
        ? new Set(
            onlyParam
              .split(",")
              .map((s) => s.trim())
              .filter(Boolean),
          )
        : null,
    [onlyParam],
  );
  const demo = api.isDemoMode();
  const desktop = demo || (api.isDesktop() && !api.isWebui());
  const [plan, setPlan] = useState<CacheMovePlan | null>(null);
  const [dest, setDest] = useState("");
  const [loading, setLoading] = useState(false);
  const [verifying, setVerifying] = useState(false);
  const [verify, setVerify] = useState<CacheVerifyResult | null>(null);
  const [stage, setStage] = useState<Stage>("idle");
  const [progress, setProgress] = useState<CacheMoveProgress | null>(null);
  const [result, setResult] = useState<CacheMoveResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  // `?confirm=1`：直接展开确认弹窗（截图 / 演示用）。
  const [confirmOpen, setConfirmOpen] = useState(params.get("confirm") === "1");
  const [cleanupOpen, setCleanupOpen] = useState(false);
  /** 删除方式：进回收站（可还原）还是直接永久删掉。 */
  const [cleanupMode, setCleanupMode] = useState<"recycle" | "permanent">("recycle");
  const [selected, setSelected] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  /** 正在删备份（几十万个小文件要几十秒，必须给进度）。 */
  const [cleaning, setCleaning] = useState(false);
  /** 上一次清理的步骤日志（失败时能看清是哪个路径删不掉）。 */
  const [cleanupLogs, setCleanupLogs] = useState<CacheMoveStep[]>([]);
  /**
   * 逐目录的迁移设置。
   *
   * - `on`     = 本次**是否迁移**这个目录。没勾的完全不碰 —— 这是关键，
   *              之前这个开关只影响「放哪儿」，结果想只迁国际版也把国内版一起搬了。
   * - `custom` = 单独指定的目标根目录；**留空表示用上面的「默认位置」**，
   *              这样改默认位置时没单独指定过的目录会跟着走。
   */
  const [perDest, setPerDest] = useState<Record<string, { on: boolean; custom: string }>>({});
  const destTouched = useRef(false);
  const planRequest = useRef(0);
  const verifyRequest = useRef(0);
  // State alone cannot stop a second click before React commits the disabled controls.
  const operation = useRef(false);
  const operationPending = busy || cleaning || stage === "running";

  /** 只读体检；用户编辑过的草稿不由扫描结果回灌。 */
  const load = useCallback(async (fresh = false) => {
    const request = ++planRequest.current;
    setLoading(true);
    if (!operation.current) setError(null);
    try {
      const p = await api.cacheMovePlan(destTouched.current ? dest : undefined, { fresh });
      if (request !== planRequest.current) return;
      setPlan(p);
      if (!destTouched.current) setDest(p.destDefault);
      // 首次进来每个目录都是「参与迁移 + 用默认位置」；目录各自留空表示沿用默认位置。
      // ?only= 只勾选列出的；?split=1 时改成「每个目录一个盘」并单独指定路径。
      const otherDrives = p.drives.filter((dr) => !dr.system);
      setPerDest((prev) =>
        Object.fromEntries(
          p.dirs.map((d, i) => {
            if (prev[d.name]) return [d.name, prev[d.name]];
            if (onlySet && !onlySet.has(d.name)) return [d.name, { on: false, custom: "" }];
            if (customParam) return [d.name, { on: true, custom: customParam }];
            if (forceSplit && otherDrives.length > 0) {
              const dr = otherDrives[i % otherDrives.length];
              return [d.name, { on: true, custom: `${dr.letter}${SEP}WorkBuddyData` }];
            }
            return [d.name, { on: true, custom: "" }];
          }),
        ),
      );
    } catch (e) {
      if (request === planRequest.current) setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (request === planRequest.current) setLoading(false);
    }
  }, [dest, onlySet, customParam, forceSplit]);

  const loadVerify = useCallback(async (fresh = false) => {
    const request = ++verifyRequest.current;
    setVerifying(true);
    try {
      const v = await api.cacheMoveVerify({ fresh });
      if (request === verifyRequest.current) setVerify(v);
    } catch (e) {
      if (request === verifyRequest.current) setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (request === verifyRequest.current) setVerifying(false);
    }
  }, []);

  useEffect(() => {
    if (!desktop) return;
    void load();
    void loadVerify();
    return () => {
      planRequest.current++;
      verifyRequest.current++;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [desktop]);

  // 迁移进度事件。
  useEffect(() => {
    // 演示 / 浏览器里没有 Tauri 事件通道，监听会直接抛。
    if (!desktop || demo) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<CacheMoveProgress>("cache-move-progress", (ev) => {
      if (!disposed) setProgress(ev.payload);
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    }).catch((e) => {
      if (!disposed) setError(e instanceof Error ? e.message : String(e));
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [desktop, demo]);

  const plans = useMemo(() => plan?.dirs ?? [], [plan]);
  const movable = useMemo(() => plans.filter((d) => d.movable && d.exists && !d.isLink), [plans]);
  const backups = verify?.backups ?? [];

  /** 本次真正要迁移的目录。**没勾的完全不碰**。 */
  const included = useMemo(
    () => movable.filter((d) => perDest[d.name]?.on ?? false),
    [movable, perDest],
  );

  /**
   * 勾选中、且它自己的应用正在跑的目录。
   *
   * 🔴 只拦这些 —— 没勾的目录，它的应用在跑也无所谓。
   * 这是「只想迁国际版，却被要求把国内版也关掉」的修复点。
   */
  const heldSelected = useMemo(() => included.filter((d) => d.held), [included]);

  /** 改某个目录的设置（勾选 / 单独路径）。 */
  const setRow = useCallback((name: string, patch: Partial<{ on: boolean; custom: string }>) => {
    if (operation.current) return;
    setPerDest((prev) => {
      const cur = prev[name] ?? { on: false, custom: "" };
      return { ...prev, [name]: { ...cur, ...patch } };
    });
  }, []);

  const selectAll = useCallback(() => {
    if (operation.current) return;
    setPerDest((prev) => {
      const next = { ...prev };
      for (const d of movable) next[d.name] = { on: true, custom: next[d.name]?.custom ?? "" };
      return next;
    });
  }, [movable]);

  const selectNone = useCallback(() => {
    if (operation.current) return;
    setPerDest((prev) => {
      const next = { ...prev };
      for (const d of movable) next[d.name] = { on: false, custom: next[d.name]?.custom ?? "" };
      return next;
    });
  }, [movable]);

  /** 某个目录最终用的目标根目录：单独指定优先，否则用默认位置。去掉末尾重复的目录名。 */
  const rootFor = useCallback(
    (name: string) => stripTrailingName(perDest[name]?.custom?.trim() || dest.trim(), name),
    [perDest, dest],
  );

  /** 某个目录最终落点（根目录 + 目录名）。 */
  const finalPathFor = useCallback(
    (name: string) => {
      const root = rootFor(name);
      return root ? `${root}${SEP}${name}` : "";
    },
    [rootFor],
  );

  /** 每个目标根目录 → 会被放进去的目录与合计体积（只统计本次要迁的）。 */
  const rootsUsed = useMemo(() => {
    const m = new Map<string, { labels: string[]; bytes: number }>();
    for (const d of included) {
      const r = rootFor(d.name);
      if (!r) continue;
      const cur = m.get(r) ?? { labels: [], bytes: 0 };
      cur.labels.push(d.label);
      cur.bytes += d.bytes;
      m.set(r, cur);
    }
    return Array.from(m.entries()).map(([root, v]) => ({ root, ...v }));
  }, [included, rootFor]);

  /** 分开放的目录数（>1 就是国内/国外分开）。 */
  const splitCount = rootsUsed.length;

  /** 本次要搬的合计体积。 */
  const includedBytes = useMemo(() => included.reduce((n, d) => n + d.bytes, 0), [included]);
  const includedText = fmtBytes(includedBytes);

  /** 哪个目标盘装不下 —— 按盘各算各的。 */
  const spaceIssues = useMemo(() => {
    const out: { letter: string; free: string; need: number }[] = [];
    for (const g of rootsUsed) {
      const letter = g.root.slice(0, 2).toUpperCase();
      const drive = plan?.drives.find((d) => d.letter.toUpperCase() === letter);
      if (!drive) continue;
      if (drive.free < g.bytes * 1.05) {
        out.push({ letter: drive.letter, free: drive.freeText, need: g.bytes });
      }
    }
    return out;
  }, [rootsUsed, plan]);

  async function runMigration() {
    if (operation.current || demo || included.length === 0) return;
    operation.current = true;
    // In-flight reads must not publish pre-operation filesystem state.
    planRequest.current++;
    verifyRequest.current++;
    setConfirmOpen(false);
    setBusy(true);
    setStage("running");
    setResult(null);
    setError(null);
    setProgress(null);
    try {
      // 只传勾选的目录 —— 没勾的一个字节都不会动。
      const targets = included.map((d) => ({ name: d.name, dest: rootFor(d.name) }));
      const r = await api.cacheMoveRun(targets);
      setResult(r);
      setStage("done");
      if (r.ok) {
        toast.success(t("迁移完成"), {
          description: t("{p0} 个目录已搬到 {p1}", { p0: (r.moved.length), p1: (rootsUsed.length > 1 ? `${rootsUsed.length} 个位置` : rootsUsed[0]?.root ?? "") }),
        });
      } else {
        toast.error(t("迁移未全部完成"), { description: t("看下面的步骤日志") });
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setStage("idle");
    } finally {
      await Promise.all([load(true), loadVerify(true)]);
      operation.current = false;
      setBusy(false);
    }
  }

  /**
   * 在文件管理器里打开一个目录。
   *
   * 迁移后应用和资源管理器看到的仍是原家目录路径（联接对程序透明），
   * 所以需要一个口子把人直接带到数据真正所在的地方。
   */
  async function openDir(path: string | null) {
    if (!path) return;
    if (demo) {
      toast.message(t("演示模式不打开目录"), { description: path });
      return;
    }
    try {
      await api.cacheMoveOpen(path);
    } catch (e) {
      toast.error(t("打不开这个目录"), { description: e instanceof Error ? e.message : String(e) });
    }
  }

  async function doRollback() {
    if (operation.current || demo) return;
    operation.current = true;
    planRequest.current++;
    verifyRequest.current++;
    setBusy(true);
    setError(null);
    try {
      const r = await api.cacheMoveRollback();
      const failed = !r.ok || r.partial || Boolean(r.error) || r.logs.some((step) => !step.ok);
      if (failed) {
        const detail = [r.error, ...r.logs.filter((step) => !step.ok).map((step) => step.message)].filter(Boolean).join("；");
        toast.error(t("回滚未全部完成"), { description: detail || t("看下面的步骤日志") });
      } else {
        toast.success(t("已回滚"), { description: r.restored.length ? t("恢复：{p0}", { p0: (r.restored.join("、")) }) : t("没有需要回滚的条目") });
      }
      setResult({ ok: !failed, moved: [], backups: [], logs: r.logs, placed: [] });
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      await Promise.all([load(true), loadVerify(true)]);
      operation.current = false;
      setBusy(false);
    }
  }

  async function doCleanup() {
    if (operation.current || demo || selected.length === 0) return;
    operation.current = true;
    planRequest.current++;
    verifyRequest.current++;
    setCleanupOpen(false);
    setCleaning(true);
    setError(null);
    setProgress(null);
    setCleanupLogs([]);
    try {
      const permanent = cleanupMode === "permanent";
      const r = await api.cacheMoveCleanup(selected, permanent);
      setCleanupLogs(r.logs);
      const okCount = r.removed.length;
      if (okCount) {
        toast.success(
          permanent ? t("已彻底删除 {p0} 个备份", { p0: (okCount) }) : t("{p0} 个备份已移入回收站", { p0: (okCount) }),
          {
            description:
              !permanent && r.removed.length === selected.length
                ? t("想真正腾出空间，右键回收站 → 清空")
                : r.removed.length === selected.length
                  ? t("空间已经释放了")
                  : t("有没删掉的，看下面的日志"),
          },
        );
        // 删成功的从选中里去掉，失败的留着方便重试
        setSelected((prev) => prev.filter((p) => !r.removed.includes(p)));
      } else {
        toast.error(t("没有删除任何东西"), {
          description: r.logs.find((l) => !l.ok)?.message,
        });
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      await Promise.all([load(true), loadVerify(true)]);
      operation.current = false;
      setCleaning(false);
    }
  }

  const header = (
    <header>
      <h1 className="text-[28px] font-semibold tracking-tight">{t("缓存迁移")}</h1>
      <p className="mt-2 text-sm leading-6 text-muted-foreground">
        WorkBuddy 把运行数据全放在家目录（国内版{" "}
        <code className="rounded bg-muted px-1 py-0.5">~/.workbuddy</code>、国际版{" "}
        <code className="rounded bg-muted px-1 py-0.5">~/.workbuddy-ai</code>），时间一长能涨到二十多 GB、全压在系统盘。
        这里把数据搬到别的盘，原路径改建 <span className="font-medium">{t("NTFS 目录联接")}</span>{t("，客户端完全感知不到，也不需要改任何配置。")}
      </p>
    </header>
  );

  if (!desktop) {
    return (
      <div className="mx-auto min-w-0 w-full max-w-[1180px] px-4 py-6 sm:px-8 sm:py-9">
        {header}
        <Alert className="mt-6">
          <AlertDescription>
            {t("缓存迁移要在")}<span className="font-medium">{t("桌面应用")}</span>里使用 —— 它要跑 robocopy
            复制十几 GB、再调用系统命令建目录联接，浏览器和服务端模式都做不到。
          </AlertDescription>
        </Alert>
      </div>
    );
  }

  // 只有「勾选中且被占用」才禁掉开始按钮；全局的 canRun 只管平台/目标盘这类硬条件。
  const blocked = plan && !plan.canRun;
  const anyHeldSelected = heldSelected.length > 0;
  return (
    <div className="mx-auto min-w-0 w-full max-w-[1180px] space-y-4 px-4 py-6 sm:px-8 sm:py-9">
      {header}

      {error && (
        <Alert variant="destructive">
          <AlertDescription className="break-all">{error}</AlertDescription>
        </Alert>
      )}

      {/* ---------------------------------------------------------- 现状 */}
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardContent className="p-0">
          <div className="flex items-center justify-between gap-3 border-b border-border/50 px-5 py-3">
            <div className="flex items-center gap-2">
              <HardDrive className="size-4 text-muted-foreground" />
              <h2 className="text-base font-semibold tracking-tight">{t("当前占用")}</h2>
              {plan && (
                <Badge variant="secondary" className="h-5 border-0 px-1.5 text-[11px]">
                  合计 {plan.totalText} · {plan.totalFiles.toLocaleString("zh-CN")} 个文件
                </Badge>
              )}
            </div>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                if (operation.current) return;
                void load(true);
                void loadVerify(true);
              }}
              disabled={loading || verifying || operationPending}
            >
              {loading || verifying ? (
                <Loader2 className="size-3.5 animate-spin" />
              ) : (
                <RefreshCw className="size-3.5" />
              )}
              刷新
            </Button>
          </div>

          <div className="divide-y divide-border/50">
            {plans.map((d) => (
              <div key={d.name} className="flex items-center gap-3 px-5 py-3">
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="text-[13px] font-medium leading-5">{d.label}</span>
                    <code className="text-[11px] text-muted-foreground">{d.name}</code>
                  </div>
                  <div className="mt-0.5 flex items-center gap-1.5 text-xs leading-5 text-muted-foreground">
                    {d.isLink ? (
                      <>
                        <Link2 className="size-3.5 shrink-0" />
                        <span className="break-all">{d.linkTarget ?? "?"}</span>
                      </>
                    ) : (
                      <span className="break-all">{d.exists ? d.path : t("不存在")}</span>
                    )}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {d.isLink ? (
                    <>
                      <Badge variant="secondary" className="border-0 bg-emerald-50 text-emerald-700">
                        {t("已是联接")}
                      </Badge>
                      <Button
                        variant="ghost"
                        size="sm"
                        className="h-6 px-1.5 text-[11px] font-normal text-muted-foreground"
                        onClick={() => void openDir(d.linkTarget)}
                        title={t("打开数据真正所在的位置：{p0}", { p0: (d.linkTarget ?? "") })}
                      >
                        <FolderOpen className="size-3" />
                        {t("打开")}
                      </Button>
                    </>
                  ) : d.exists ? (
                    <>
                      {d.held && (
                        <Badge
                          variant="secondary"
                          className="border-0 bg-amber-50 text-amber-700"
                          title={t("{p0} 正在运行，占用着这个目录", { p0: (d.heldBy.join(" / ")) })}
                        >
                          {t("应用中")}
                        </Badge>
                      )}
                      <span className="text-[13px] tabular-nums">{d.sizeText}</span>
                    </>
                  ) : (
                    <span className="text-xs text-muted-foreground">—</span>
                  )}
                </div>
              </div>
            ))}
          </div>

          {/*
            这块是给「迁完了但设置页还是老路径」这个疑问准备的。
            联接对应用透明是设计目标，不是没生效 —— 但不说清楚，谁都会以为失败。
          */}
          {plans.some((d) => d.isLink) && (
            <div className="border-t border-border/50 bg-muted/25 px-5 py-3">
              <p className="text-[11px] leading-5 text-muted-foreground">
                <span className="font-medium text-foreground">{t("已经是联接的那几行，原路径不会变。")}</span>
                应用自己的「设置 → 系统缓存目录」里显示的仍是原来的家目录路径（例如{" "}
                <code className="rounded bg-muted px-1">
                  {plans.find((d) => d.isLink)?.path}
                </code>
                ），用资源管理器打开也是这个路径 —— 这是正常的，目录联接对程序完全透明，
                应用压根不知道数据换盘了。
                <span className="font-medium text-foreground">{t("判断有没有真的搬走，看两处")}</span>
                {t("：这里的状态是「已是联接」并且指向目标盘；应用设置页里那条「磁盘」容量变成了目标盘的容量。")}
              </p>
            </div>
          )}
        </CardContent>
      </Card>

      {/*
        🔴 阻塞提示**不再是全局的**：只拦「本次勾选、且它自己的应用在跑」的目录。
        以前不管迁哪个都要求两个应用都退 —— 只想迁国际版也做不到。
      */}
      {plan?.platformNote && (
        <Alert>
          <AlertDescription>{plan.platformNote}</AlertDescription>
        </Alert>
      )}

      {heldSelected.length > 0 && (
        <Alert variant="destructive">
          <AlertTriangle className="size-4" />
          <AlertDescription>
            要迁的目录里有 {heldSelected.length} 个正被应用占用，先退掉
            <span className="font-medium">
              {" "}
              {Array.from(new Set(heldSelected.flatMap((d) => d.heldBy))).join(" / ")}{" "}
            </span>
            {t("再迁移（托盘图标右键 → 退出，窗口关掉不够）。")}
            <span className="font-medium">{t("另一个版本不用关")}</span>；
            把被占用的那几行取消勾选，也能立刻开迁。
            <br />
            {t("被占用：")}<span className="font-medium">{heldSelected.map((d) => d.label).join("、")}</span>
          </AlertDescription>
        </Alert>
      )}

      {heldSelected.length === 0 && plan && plan.blocking.length > 0 && (
        <Alert>
          <AlertDescription>
            {plan.blocking.map((p) => (p === "WorkBuddyAI.exe" ? "国际版" : "国内版")).join(" / ")}
            在运行，但不在本次要迁移的目录里 —— <span className="font-medium">{t("不影响，可以直接迁")}</span>。
          </AlertDescription>
        </Alert>
      )}

      {plan && plan.blocking.length === 0 && plan.warnings.length > 0 && (
        <Alert>
          <AlertDescription>
            检测到 {plan.warnings.join(" / ")} 在运行。它不直接占用这些目录，但如果迁移中途报「改名失败」，先把它也退掉再重试。
          </AlertDescription>
        </Alert>
      )}

      {/* ---------------------------------------------------------- 目标位置 */}
      <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
        <CardContent className="space-y-4 p-5">
          <div>
            <h2 className="text-base font-semibold tracking-tight">{t("要迁移的目录与目标位置")}</h2>
            <p className="mt-1 text-xs leading-5 text-muted-foreground">
              {t("数据会整份复制过去，原位置只留一个零占用的联接，源数据一个字节都不会删。")}
              <span className="font-medium">{t("没勾的目录这次完全不碰")}</span>；
              国内版和国际版可以分开放到不同的盘，也可以都放同一个文件夹。
              <br />
              {t("目标目录里若已经有内容（比如上次迁移中途失败留下的半份拷贝），会")}
              <span className="font-medium">{t("增量补齐、只补不删")}</span>
              {t("—— 不用先手工清空，也不会覆盖掉里面的东西。")}
            </p>
          </div>

          <div className="space-y-2">
            <Label htmlFor="cache-dest" className="text-[13px]">
              {t("默认位置")}
            </Label>
            <Input
              id="cache-dest"
              disabled={operationPending}
              value={dest}
              spellCheck={false}
              onChange={(e) => {
                if (operation.current) return;
                destTouched.current = true;
                setDest(e.target.value);
              }}
              placeholder={`E:${SEP}WorkBuddyData`}
              className="font-mono text-[13px]"
            />
            <div className="flex flex-wrap gap-1.5 pt-0.5">
              {(plan?.drives ?? []).map((d) => (
                <button
                  key={d.letter}
                  type="button"
                  disabled={operationPending}
                  onClick={() => {
                    if (operation.current) return;
                    destTouched.current = true;
                    setDest(`${d.letter}${SEP}WorkBuddyData`);
                  }}
                  className={cn(
                    "rounded-md border border-border/60 px-2 py-1 text-[11px] leading-4 transition-colors hover:bg-muted",
                    d.system && "opacity-60",
                  )}
                  title={t("{p0} 可用 {p1} / 共 {p2}", { p0: (d.letter), p1: (d.freeText), p2: (d.totalText) })}
                >
                  {d.letter} 可用 {d.freeText}
                  {d.system ? t("（系统盘）") : ""}
                </button>
              ))}
            </div>
            <p className="text-[11px] leading-4 text-muted-foreground/80">
              下面路径留空的目录都放到这里；填了路径的走各自的。
              填的是<span className="font-medium">{t("根目录")}</span>{t("，若末尾已经是该目录名就不会重复拼。")}
            </p>
          </div>

          {/* 逐目录：勾选参与 + 可单独指定路径 */}
          {movable.length > 0 && (
            <div className="space-y-2 border-t border-border/50 pt-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Label className="text-[13px]">{t("要迁移哪些")}</Label>
                  <span className="text-[11px] text-muted-foreground">
                    勾了才会动，没勾的这次跳过
                    {plans.some((d) => d.isLink) && t("；已经是联接的目录不在这里列（上面「当前占用」里能看）")}
                  </span>
                </div>
                <div className="flex items-center gap-1.5">
                  <Badge variant="secondary" className="h-5 border-0 px-1.5 text-[11px]">
                    已选 {included.length}/{movable.length}
                  </Badge>
                  {splitCount > 1 && (
                    <Badge variant="secondary" className="h-5 border-0 px-1.5 text-[11px]">
                      分放到 {splitCount} 个位置
                    </Badge>
                  )}
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-6 px-1.5 text-[11px] font-normal text-muted-foreground"
                    onClick={selectAll}
                    disabled={operationPending || included.length === movable.length}
                  >
                    {t("全选")}
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-6 px-1.5 text-[11px] font-normal text-muted-foreground"
                    onClick={selectNone}
                    disabled={operationPending || included.length === 0}
                  >
                    {t("全不选")}
                  </Button>
                </div>
              </div>

              <div className="divide-y divide-border/40">
                {movable.map((d) => {
                  const o = perDest[d.name] ?? { on: false, custom: "" };
                  const resolved = finalPathFor(d.name);
                  const usingDefault = !o.custom.trim();
                  const id = `cache-dest-${d.name}`;
                  return (
                    <div key={d.name} className="space-y-1.5 py-2.5">
                      <div className="flex items-center gap-3">
                        <Switch
                          id={id}
                          disabled={operationPending}
                          checked={o.on}
                          onCheckedChange={(on) => setRow(d.name, { on })}
                        />
                        <label
                          htmlFor={id}
                          className="flex min-w-0 flex-1 cursor-pointer items-center gap-2"
                        >
                          <span className="text-[13px] font-medium leading-5">{d.label}</span>
                          <code className="text-[11px] text-muted-foreground">{d.name}</code>
                          <span className="text-[11px] tabular-nums text-muted-foreground">
                            {d.sizeText}
                          </span>
                        </label>
                        <span
                          className={cn(
                            "shrink-0 text-[11px]",
                            !o.on
                              ? "text-muted-foreground/45"
                              : d.held
                                ? "font-medium text-amber-600"
                                : "text-muted-foreground/70",
                          )}
                        >
                          {!o.on
                            ? t("本次跳过")
                            : d.held
                              ? t("应用在跑，先退出")
                              : usingDefault
                                ? t("用默认位置")
                                : t("单独位置")}
                        </span>
                      </div>

                      {o.on && (
                        <div className="space-y-1.5 pl-0.5">
                          <div className="flex items-center gap-1.5">
                            <Input
                              disabled={operationPending}
                              value={o.custom}
                              spellCheck={false}
                              onChange={(e) => setRow(d.name, { on: true, custom: e.target.value })}
                              placeholder={resolved || t("填目标根目录，例如 F:{p0}WorkBuddyAI-Data", { p0: (SEP) })}
                              className="font-mono text-[12px]"
                            />
                            {!usingDefault && (
                              <Button
                                variant="ghost"
                                size="sm"
                                className="h-8 shrink-0 px-2 text-[11px] font-normal text-muted-foreground"
                                disabled={operationPending}
                                onClick={() => setRow(d.name, { on: true, custom: "" })}
                              >
                                {t("用默认")}
                              </Button>
                            )}
                          </div>
                          <div className="flex flex-wrap gap-1.5">
                            {(plan?.drives ?? []).map((dr) => (
                              <button
                                key={dr.letter}
                                type="button"
                                disabled={operationPending}
                                onClick={() =>
                                  setRow(d.name, { on: true, custom: `${dr.letter}${SEP}WorkBuddyData` })
                                }
                                className="rounded-md border border-border/60 px-2 py-0.5 text-[11px] leading-4 transition-colors hover:bg-muted"
                              >
                                {dr.letter} {dr.freeText}
                              </button>
                            ))}
                          </div>
                          <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
                            <ArrowRight className="size-3 shrink-0" />
                            <span className="break-all">{resolved || "—"}</span>
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {spaceIssues.length > 0 && (
            <Alert variant="destructive">
              <AlertTriangle className="size-4" />
              <AlertDescription>
                {spaceIssues
                  .map(
                    (s) =>
                      t("{p0} 只剩 {p1}，装不下要放进去的 {p2}（建议留 5% 余量）", { p0: (s.letter), p1: (s.free), p2: (fmtBytes(s.need)) }),
                  )
                  .join("；")}
              </AlertDescription>
            </Alert>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <Button
              onClick={() => setConfirmOpen(true)}
              disabled={
                Boolean(blocked) ||
                included.length === 0 ||
                anyHeldSelected ||
                operationPending ||
                loading ||
                verifying ||
                rootsUsed.some((g) => !g.root) ||
                spaceIssues.length > 0
              }
            >
              {stage === "running" ? (
                <Loader2 className="size-3.5 animate-spin" />
              ) : (
                <Play className="size-3.5" />
              )}
              {stage === "running" ? "迁移中…" : "开始迁移"}
            </Button>
            <span className="text-xs text-muted-foreground">
              {movable.length === 0
                ? t("所有目录都已经是联接，无需迁移")
                : included.length === 0
                  ? t("先勾选要迁移的目录")
                  : anyHeldSelected
                    ? t("有 {p0} 个目录被应用占用，先退出或取消勾选", { p0: (heldSelected.length) })
                    : t("将迁移 {p0} 个目录 · {p1}", { p0: (included.length), p1: (includedText) })}
            </span>
          </div>

          {stage === "running" && (
            <div className="space-y-2 pt-1">
              <div className="flex items-center justify-between text-xs">
                <span className="text-muted-foreground">
                  {progress ? PHASE_LABEL[progress.phase] ?? progress.phase : t("准备中")}
                  {progress ? ` · ${progress.detail}` : ""}
                </span>
                <span className="tabular-nums text-muted-foreground">
                  {progress ? `${progress.percent}%` : "0%"}
                </span>
              </div>
              <ProgressBar percent={progress?.percent ?? 0} />
              <p className="text-[11px] leading-4 text-muted-foreground/80">
                {t("复制期间请不要打开 WorkBuddy。几十 GB 可能要几分钟。")}
              </p>
            </div>
          )}
        </CardContent>
      </Card>

      {/* ---------------------------------------------------------- 结果日志 */}
      {result && result.logs.length > 0 && (
        <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
          <CardContent className="p-5">
            <h2 className="text-base font-semibold tracking-tight">
              {result.ok ? t("迁移结果") : t("没有全部完成")}
            </h2>
            <div className="mt-2 divide-y divide-border/40">
              {result.logs.map((s, i) => (
                <StepRow key={`${s.name}-${i}`} step={s} />
              ))}
            </div>
            {result.ok && result.placed.length > 0 && (
              <p className="mt-3 rounded-lg bg-muted/50 p-3 text-xs leading-5 text-muted-foreground">
                <span className="font-medium text-foreground">{t("怎么确认真的迁好了：")}</span>
                {t("往上翻到「当前占用」，被迁的那几行状态会变成")}
                <span className="font-medium text-foreground">{t("「已是联接」")}</span>
                并指向目标盘。应用自己的设置页仍会显示原来的家目录路径 ——
                那是正常的（目录联接对程序透明），但它的「磁盘」容量会变成目标盘的。
              </p>
            )}
            {result.ok && result.backups.length > 0 && (
              <p className="mt-3 rounded-lg bg-muted/50 p-3 text-xs leading-5 text-muted-foreground">
                {t("源目录没有被删除，只是改名保留了：")}
                <br />
                {result.backups.map((b) => (
                  <code key={b} className="break-all">
                    {b}
                  </code>
                ))}
                <br />
                {t("启动一次 WorkBuddy 确认记忆 / 技能 / 会话都在，正常用几天之后再到下面清理，系统盘的空间才会真正释放。")}
              </p>
            )}
          </CardContent>
        </Card>
      )}

      {/* ---------------------------------------------------------- 备份清理 */}
      {(backups.length > 0 || plan?.dirs.some((d) => d.backup)) && (
        <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
          <CardContent className="p-5">
            <div className="flex items-center justify-between gap-3">
              <h2 className="text-base font-semibold tracking-tight">{t("遗留备份")}</h2>
              <div className="flex items-center gap-2">
                <Button
                  size="sm"
                  variant="outline"
                  disabled={selected.length === 0 || operationPending}
                  onClick={() => {
                    setCleanupMode("recycle");
                    setCleanupOpen(true);
                  }}
                  title={t("整份移入回收站：文件再多也快，删错了还能还原")}
                >
                  {cleaning ? (
                    <Loader2 className="size-3.5 animate-spin" />
                  ) : (
                    <Recycle className="size-3.5" />
                  )}
                  移到回收站（{selected.length}）
                </Button>
                <Button
                  size="sm"
                  variant="outline"
                  disabled={selected.length === 0 || operationPending}
                  onClick={() => {
                    setCleanupMode("permanent");
                    setCleanupOpen(true);
                  }}
                  className="border-destructive/40 text-destructive hover:bg-destructive/10 hover:text-destructive"
                  title={t("不经过回收站直接删除，删掉就找不回来了")}
                >
                  <Trash2 className="size-3.5" />
                  彻底删除（{selected.length}）
                </Button>
              </div>
            </div>
            <p className="mt-1 text-xs leading-5 text-muted-foreground">
              {t("这些是迁移时改名留下的源目录。确认客户端一切正常之后再删。")}
              <span className="font-medium">{t("移到回收站")}</span>：整份移走、快，删错了还能还原，
              但空间要清空回收站之后才腾出来；<span className="font-medium">{t("彻底删除")}</span>{t("：不经过回收站、空间立刻释放，但不可还原。")}
            </p>

            {cleaning && (
              <div className="mt-3 space-y-1.5">
                <div className="flex items-center justify-between text-xs text-muted-foreground">
                  <span>
                    {progress?.phase === "cleanup"
                      ? t("正在删除 · {p0}", { p0: (progress.detail) })
                      : t("正在移入回收站…（文件多的时候要等一会）")}
                  </span>
                  <span className="tabular-nums">{progress?.percent ?? 0}%</span>
                </div>
                <ProgressBar percent={progress?.percent ?? 0} />
              </div>
            )}

            {cleanupLogs.length > 0 && (
              <div className="mt-3 divide-y divide-border/40 rounded-lg border border-border/60 px-3 py-1">
                {cleanupLogs.map((s, i) => (
                  <StepRow key={`${s.name}-${i}`} step={s} />
                ))}
              </div>
            )}

            <div className="mt-3 divide-y divide-border/40">
              {backups.map((b: CacheBackupItem) => (
                <label key={b.path} className="flex cursor-pointer items-center gap-3 py-2.5">
                  <input
                    type="checkbox"
                    className="size-3.5 shrink-0 accent-current"
                    disabled={operationPending}
                    checked={selected.includes(b.path)}
                    onChange={(e) =>
                      setSelected((prev) =>
                        e.target.checked ? [...prev, b.path] : prev.filter((p) => p !== b.path),
                      )
                    }
                  />
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-[13px] leading-5">{b.name}</div>
                    <div className="truncate text-xs leading-5 text-muted-foreground">{b.path}</div>
                  </div>
                  <div className="shrink-0 text-xs tabular-nums text-muted-foreground">
                    {b.sizeText} · {b.files.toLocaleString("zh-CN")} 个文件
                  </div>
                </label>
              ))}
              {backups.length === 0 && (
                <p className="py-3 text-xs text-muted-foreground">{t("正在读取备份体积…")}</p>
              )}
            </div>
          </CardContent>
        </Card>
      )}

      {/* ---------------------------------------------------------- 回滚 */}
      {plans.some((d) => d.isLink) && (
        <Card className="min-w-0 gap-0 overflow-hidden rounded-xl py-0 shadow-none">
          <CardContent className="flex items-start justify-between gap-4 p-5">
            <div className="min-w-0">
              <h2 className="text-base font-semibold tracking-tight">{t("回滚")}</h2>
              <p className="mt-1 text-xs leading-5 text-muted-foreground">
                {t("删掉联接、把备份改名回到原位。只在客户端打不开或数据看着不对时用。")}
              </p>
            </div>
            <Button
              variant="outline"
              size="sm"
              disabled={operationPending || loading || verifying || plans.some((d) => d.isLink && !d.backup)}
              onClick={() => void doRollback()}
            >
              {busy ? <Loader2 className="size-3.5 animate-spin" /> : <RotateCcw className="size-3.5" />}
              回滚到迁移前
            </Button>
          </CardContent>
        </Card>
      )}

      {/* ---------------------------------------------------------- 确认弹窗 */}
      <Dialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{t("确认开始迁移？")}</DialogTitle>
            <DialogDescription>
              先把数据整份复制到目标盘并逐项校验，全部一致之后才会改名 + 建联接。中途任何一步失败都会自动改回原样。
              本次只迁移下面列出的 {included.length} 个目录，其它目录不动。
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-2 text-[13px] leading-6">
            <div className="rounded-lg bg-muted/50 p-3">
              {rootsUsed.map((g, i) => (
                <div key={g.root} className={cn(i > 0 && "mt-2 border-t border-border/50 pt-2")}>
                  <div className="break-all font-mono text-[11px] text-muted-foreground">
                    {g.root}
                  </div>
                  {included
                    .filter((d) => rootFor(d.name) === g.root)
                    .map((d) => (
                      <div key={d.name} className="flex items-center justify-between gap-2">
                        <span className="truncate">{d.label}</span>
                        <span className="shrink-0 tabular-nums text-muted-foreground">
                          {d.sizeText}
                        </span>
                      </div>
                    ))}
                </div>
              ))}
              <div className="mt-1 flex items-center justify-between gap-2 border-t border-border/50 pt-1 font-medium">
                <span>{t("合计")}</span>
                <span className="tabular-nums">{includedText}</span>
              </div>
            </div>
            <div className="flex items-start gap-2 text-xs leading-5 text-muted-foreground">
              <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
              <span>
                复制期间不要中途启动上面列出的那几个应用（没在列表里的版本不用管，可以照常开着）。
                源目录不会删除，只是改名成 <code>.moved-*</code> 保留，之后可以清理或回滚。
                目标里若已经有内容（例如上次没跑完留下的），会增量补齐 —— 只补不删。
              </span>
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setConfirmOpen(false)}>
              {t("取消")}
            </Button>
            <Button
              onClick={() => void runMigration()}
              disabled={operationPending || demo || spaceIssues.length > 0 || rootsUsed.some((g) => !g.root)}
            >
              <Play className="size-3.5" />
              {t("开始迁移")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* ---------------------------------------------------------- 清理确认 */}
      <Dialog open={cleanupOpen} onOpenChange={setCleanupOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>
              {cleanupMode === "permanent" ? "彻底删除这些备份？" : "把备份移入回收站？"}
            </DialogTitle>
            <DialogDescription>
              {cleanupMode === "permanent" ? (
                <>
                  {t("不经过回收站，")}<span className="font-medium">{t("直接删掉、无法还原")}</span>，
                  但空间立刻释放，不用再去清空回收站。
                </>
              ) : (
                <>
                  {t("会把整个备份目录移入回收站 —— 数据可以从回收站还原，但")}
                  <span className="font-medium">{t("清空回收站之后就没得恢复了")}</span>。
                  腾出系统盘空间要靠清空回收站那一步。
                </>
              )}
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-2 text-[13px] leading-6">
            <div className="rounded-lg bg-muted/50 p-3">
              {selected.map((p) => (
                <div key={p} className="break-all font-mono text-xs">
                  {p}
                </div>
              ))}
            </div>
            <div className="flex items-start gap-2 rounded-lg border border-destructive/30 bg-destructive/5 p-3 text-xs leading-5 text-destructive">
              <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
              <span>
                <span className="font-semibold">{t("动手之前先确认：")}</span>
                客户端能正常打开、记忆与历史会话都在，并且已经正常使用过一段时间。
                {cleanupMode === "permanent"
                  ? t("这一步不可逆 —— 删掉之后就找不回来了。")
                  : t("这一步可以还原（在回收站里），但清空回收站之后就找不回来了。")}
              </span>
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setCleanupOpen(false)}>
              {t("取消")}
            </Button>
            <Button variant="destructive" onClick={() => void doCleanup()} disabled={operationPending || demo}>
              {cleanupMode === "permanent" ? (
                <Trash2 className="size-3.5" />
              ) : (
                <Recycle className="size-3.5" />
              )}
              {cleanupMode === "permanent" ? "彻底删除" : "移入回收站"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
