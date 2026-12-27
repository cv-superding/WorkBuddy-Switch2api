import { t } from "@/lib/i18n";
import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, ExternalLink, Folder, Loader2 } from "lucide-react";
import { listen } from "@tauri-apps/api/event";
import { toast } from "sonner";

import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import { displayName } from "@/lib/account-display";
import * as api from "@/lib/api";
import { recordSwitch } from "@/stores/companion";
import type { AccountMeta, Session } from "@/lib/types";

interface Props {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 目标账号 */
  account: AccountMeta | null;
  /** 切换完成后刷新列表 */
  onDone?: () => void;
}

/** 切换账号弹窗：可勾选当前账号的会话复制到目标账号（路径 B）。 */
export function SwitchAccountDialog({ open, onOpenChange, account, onDone }: Props) {
  const [sessions, setSessions] = useState<Session[]>([]);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [copySessions, setCopySessions] = useState(false);
  /** 共享全部会话（user_id 置空）→ 每个账号都能看到同一份。默认开，不产生任何副本。 */
  const [shareSessions, setShareSessions] = useState(true);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  /** 展开的节点：任务 / 空间 / 文件夹。默认全部收起。 */
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [currentUid, setCurrentUid] = useState<string | null>(null);
  const [progress, setProgress] = useState("");

  const busyRef = useRef(false);
  const sessionEpoch = useRef(0);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; sessionEpoch.current++; };
  }, []);

  // Poll only during an operation, with no overlapping requests or unhandled rejection.
  useEffect(() => {
    if (!open || !busy) return;
    let cancelled = false;
    if (api.isWebui()) {
      let timer: number | undefined;
      const poll = async () => {
        try {
          const p = await api.switchProgress();
          if (!cancelled && p.progress) setProgress(p.progress);
        } catch {
          // Progress is best-effort; the switch result remains authoritative.
        }
        if (!cancelled) timer = window.setTimeout(poll, 600);
      };
      void poll();
      return () => {
        cancelled = true;
        if (timer !== undefined) window.clearTimeout(timer);
      };
    }
    let unlisten: (() => void) | undefined;
    void listen<{ message: string }>("switch-progress", (e) => {
      if (!cancelled) setProgress(e.payload.message);
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    }).catch(() => {});
    return () => { cancelled = true; unlisten?.(); };
  }, [open, busy]);

  useEffect(() => {
    const version = ++sessionEpoch.current;
    if (!open || !account || busyRef.current) return;
    setCopySessions(false);
    setSelected(new Set());
    setExpanded(new Set());
    setSessions([]);
    setCurrentUid(null);
    setError("");
    setLoadingSessions(true);
    const current = () => mounted.current && version === sessionEpoch.current;
    void api.listSessions(account.edition ?? "domestic")
      .then((res) => {
        if (!current()) return;
        setSessions(res.sessions);
        setCurrentUid(res.current);
      })
      .catch((e) => { if (current()) setError(api.asError(e)); })
      .finally(() => { if (current()) setLoadingSessions(false); });
    return () => { sessionEpoch.current++; };
  }, [open, account?.id, account?.edition]);

  function changeOpen(next: boolean) {
    if (busyRef.current) return;
    if (!next) sessionEpoch.current++;
    onOpenChange(next);
  }

  function toggleSession(id: string) {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function toggleFolder(ids: string[]) {
    setSelected((prev) => {
      const next = new Set(prev);
      const allOn = ids.length > 0 && ids.every((id) => next.has(id));
      if (allOn) ids.forEach((id) => next.delete(id));
      else ids.forEach((id) => next.add(id));
      return next;
    });
  }

  function toggleExpanded(key: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  async function doSwitch() {
    if (!account || !open || busyRef.current || loadingSessions) return;
    const version = sessionEpoch.current;
    busyRef.current = true;
    setBusy(true);
    setProgress(t("正在切换账号…"));
    setError("");
    try {
      // 国际版与国内版各有独立的会话库，两条路径都支持共享/复制
      const res = await api.switchAccount({
        accountId: account.id,
        edition: account.edition ?? "domestic",
        shareSessions,
        copySessionIds: copySessions ? [...selected] : undefined,
      });
      if (!res.ok) throw new Error(t("账号切换未完成"));
      void recordSwitch(res);
      const nickname = displayName(account);
      const targetEdition = isIntlAccount ? t("国际版") : t("国内版");
      const targetProduct = isIntlAccount ? t("WorkBuddy AI（国际版）") : t("WorkBuddy（国内版）");
      const parts: string[] = [];
      const shared = res.sessionShare?.shared;
      if (typeof shared === "number" && shared > 0) {
        parts.push(t("已把 {p0} 个会话设为多账号共享", { p0: (shared) }));
      }
      // 新版客户端的「分组」按账号隔离，会话共享后必须把分组归属一起带到目标账号，
      // 否则切号后分组整体不可见。会话保持无主，所以切到哪个号都能接着看。
      const spaces = res.sessionShare?.spacesReassigned;
      if (typeof spaces === "number" && spaces > 0) {
        parts.push(t("{p0} 个分组已跟到当前账号", { p0: (spaces) }));
      }
      if (res.sessionCopy?.copied.length) {
        const copied = res.sessionCopy.copied;
        // 附属数据（工具输出目录、产物索引、任务、文件历史）会跟着会话一起搬，
        // 报出来是为了让「东西到底搬过去没有」有据可查。
        const sideFiles = copied.reduce((n, c) => n + (c.side?.sideFiles ?? 0), 0);
        const missing = copied.reduce((n, c) => n + (c.side?.blobsMissing ?? 0), 0);
        parts.push(
          sideFiles > 0
            ? t("已复制 {p0} 个会话（含 {p1} 个附属文件）", { p0: (copied.length), p1: (sideFiles) })
            : t("已复制 {p0} 个会话", { p0: (copied.length) }),
        );
        if (missing > 0) parts.push(t("{p0} 个附件在本地找不到", { p0: (missing) }));
      }
      if (res.backup) parts.push(t("备份: {p0}", { p0: (res.backup) }));
      toast.success(t("已切换至{p0}账号「{p1}」", { p0: targetEdition, p1: nickname }), {
        description: parts.length ? parts.join("；") : t("{p0} 已重启为目标账号。", { p0: targetProduct }),
      });
      if (mounted.current && version === sessionEpoch.current) onOpenChange(false);
      onDone?.();
    } catch (e) {
      if (mounted.current && version === sessionEpoch.current) setError(api.asError(e));
    } finally {
      busyRef.current = false;
      if (mounted.current) {
        setBusy(false);
        setProgress("");
      }
    }
  }

  /** 打开系统设置授权面板（默认完全磁盘访问），供小白一键跳转。 */
  async function openPermissionSettings() {
    try {
      await api.openPermissionSettings("all_files");
    } catch (e) {
      // 打开失败时退化为提示
      setError(api.asError(e));
    }
  }

  /** 权限自检：确认完全磁盘访问是否生效。 */
  const [permCheck, setPermCheck] = useState<string | null>(null);
  async function runPermissionCheck() {
    setPermCheck(t("检测中…"));
    try {
      const res = await api.checkAuthPermission();
      setPermCheck(res.ok ? `✓ ${res.message}` : `✗ ${res.error}（${res.dir}）`);
    } catch (e) {
      setPermCheck(`✗ ${api.asError(e)}`);
    }
  }

  // 出现「无权限」错误时，自动每 2s 轮询一次授权状态；用户拖入 app 授权成功后自动恢复
  useEffect(() => {
    if (!error.includes("无权限")) return;
    let cancelled = false;
    let timer: number | undefined;
    const check = async () => {
      try {
        const res = await api.checkAuthPermission();
        if (res.ok) {
          if (!cancelled) {
            setPermCheck(t("✓ 授权成功，可以重新切换了"));
            setError("");
          }
          return;
        }
      } catch {
        /* 忽略中间态 */
      }
      if (!cancelled) timer = window.setTimeout(check, 2000);
    };
    check();
    return () => {
      cancelled = true;
      if (timer) window.clearTimeout(timer);
    };
  }, [error]);

  const copyCount = copySessions ? selected.size : 0;
  const needsPermission = error.includes("无权限");
  const isIntlAccount = account?.edition === "international";
  const sessionsEmpty = !loadingSessions && sessions.length === 0;
  const copyHint = loadingSessions
    ? t("正在加载会话…")
    : error && sessionsEmpty
      ? t("无法加载会话列表，暂不能复制")
      : sessionsEmpty
        ? currentUid
          ? t("当前账号暂无会话，无法复制")
          : t("未检测到当前登录账号，无法列出会话")
        : t("将当前账号勾选的会话以新 id 复制给目标账号（云端归属目标）");

  return (
    <Dialog open={open} onOpenChange={changeOpen}>
      <DialogContent
        onEscapeKeyDown={(event) => { if (busyRef.current) event.preventDefault(); }}
        onInteractOutside={(event) => { if (busyRef.current) event.preventDefault(); }}
        showCloseButton={!busy}
        className="flex max-h-[min(90vh,calc(100vh-2rem))] min-w-0 flex-col overflow-hidden"
      >
        <DialogHeader className="shrink-0">
          <DialogTitle>
            {t("切换到{p0}账号「{p1}」", {
              p0: isIntlAccount ? t("国际版") : t("国内版"),
              p1: account ? displayName(account) : t("该账号"),
            })}
          </DialogTitle>
          <DialogDescription>
            {t("切换会关闭并重启 {p0}，认证文件将写入目标账号。会话共享 / 复制只作用于该版本自己的会话库。", {
              p0: isIntlAccount ? t("WorkBuddy AI（国际版）") : t("WorkBuddy（国内版）"),
            })}
          </DialogDescription>
        </DialogHeader>

        {busy && (
          <div className="absolute inset-0 z-50 flex flex-col items-center justify-center gap-3 rounded-lg bg-background/85 backdrop-blur-sm">
            <Loader2 className="size-8 animate-spin text-primary" />
            <p className="text-sm font-medium">{progress || t("正在切换账号…")}</p>
            <p className="max-w-xs text-center text-xs text-muted-foreground">
              {t("正在处理中，请勿关闭窗口")}
            </p>
          </div>
        )}

        <div className="min-h-0 space-y-3 overflow-x-hidden overflow-y-auto">
          <div className="flex items-center justify-between gap-3 rounded-md border px-3 py-2.5">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium">{t("共享全部会话（推荐）")}</div>
              <div className="text-xs text-muted-foreground">
                {t("把会话归属清空，切换后每个账号都能看到同一份，切换回来还能接着聊。")}
              </div>
              <div className="text-xs text-muted-foreground">
                {t("不新增任何副本，可以放心每次切换都开。")}
              </div>
            </div>
            <Switch checked={shareSessions} onCheckedChange={setShareSessions} disabled={busy} />
          </div>

          <div className="flex items-center justify-between gap-3 rounded-md border px-3 py-2.5">
            <div className="min-w-0 flex-1">
              <div className="text-sm font-medium">{t("复制会话到目标账号")}</div>
              <div
                className={
                  sessionsEmpty
                    ? "text-xs text-amber-700 dark:text-amber-400"
                    : "text-xs text-muted-foreground"
                }
              >
                {copyHint}
              </div>
            </div>
            <Switch
              checked={copySessions}
              onCheckedChange={setCopySessions}
              disabled={busy || loadingSessions || sessions.length === 0}
            />
          </div>

          {copySessions && (
            <>
              <Separator />
              <div className="max-h-[min(20rem,45vh)] overflow-y-auto pr-1">
                {loadingSessions ? (
                  <div className="flex items-center gap-2 py-4 text-sm text-muted-foreground">
                    <Loader2 className="animate-spin" /> {t("加载会话…")}
                  </div>
                ) : sessions.length === 0 ? (
                  <p className="py-4 text-center text-sm text-muted-foreground">
                    {currentUid ? t("当前账号暂无会话") : t("未检测到当前登录账号，无法列出会话")}
                  </p>
                ) : (
                  buildSessionTree(sessions).map((kind) => {
                    const kindOpen = expanded.has(kind.key);
                    const kindSel = selectionState(kind.sessions, selected);
                    return (
                      <div key={kind.key} className="mb-0.5">
                        <div className="sticky top-0 z-10 flex items-center gap-1.5 rounded-md bg-background px-1.5 py-1">
                          <TreeCheckbox
                            allOn={kindSel.allOn}
                            someOn={kindSel.someOn}
                            onChange={() => toggleFolder(kind.sessions.map((s) => s.id))}
                            ariaLabel={t("选择{p0}", { p0: (kind.label) })}
                          />
                          <button
                            type="button"
                            className="flex min-w-0 flex-1 items-center gap-1 rounded px-1 py-0.5 text-left hover:bg-accent/50"
                            onClick={() => toggleExpanded(kind.key)}
                            aria-expanded={kindOpen}
                            aria-label={`${kindOpen ? t("折叠") : t("展开")}${kind.label}`}
                          >
                            <span className="min-w-0 flex-1 truncate text-sm font-medium">
                              {kind.label}
                              <span className="ml-1 font-normal text-muted-foreground">
                                ({kind.count})
                              </span>
                            </span>
                            {kindOpen ? (
                              <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
                            ) : (
                              <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
                            )}
                          </button>
                        </div>
                        {kindOpen && kind.key === "task" &&
                          kind.sessions.map((s) => (
                            <SessionPickRow
                              key={s.id}
                              session={s}
                              checked={selected.has(s.id)}
                              indentClass="pl-7"
                              onToggle={() => toggleSession(s.id)}
                            />
                          ))}
                        {kindOpen &&
                          kind.folders?.map((folder) => {
                            const folderOpen = expanded.has(folder.key);
                            const folderSel = selectionState(folder.sessions, selected);
                            return (
                              <div key={folder.key}>
                                <div className="flex items-center gap-1.5 px-1.5 py-0.5 pl-7">
                                  <TreeCheckbox
                                    allOn={folderSel.allOn}
                                    someOn={folderSel.someOn}
                                    onChange={() => toggleFolder(folder.sessions.map((s) => s.id))}
                                    ariaLabel={t("选择文件夹 {p0}", { p0: (folder.label) })}
                                  />
                                  <button
                                    type="button"
                                    className="flex min-w-0 flex-1 items-center gap-1.5 rounded px-1 py-0.5 text-left hover:bg-accent/50"
                                    onClick={() => toggleExpanded(folder.key)}
                                    aria-expanded={folderOpen}
                                    aria-label={t("{p0}文件夹 {p1}", { p0: (folderOpen ? t("折叠") : t("展开")), p1: (folder.label) })}
                                  >
                                    <Folder className="size-3.5 shrink-0 text-muted-foreground" />
                                    <span className="min-w-0 flex-1 truncate text-sm">
                                      {folder.label}
                                    </span>
                                    {folderOpen ? (
                                      <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
                                    ) : (
                                      <ChevronRight className="size-3.5 shrink-0 text-muted-foreground" />
                                    )}
                                  </button>
                                </div>
                                {folderOpen &&
                                  folder.sessions.map((s) => (
                                    <SessionPickRow
                                      key={s.id}
                                      session={s}
                                      checked={selected.has(s.id)}
                                      indentClass="pl-12"
                                      onToggle={() => toggleSession(s.id)}
                                    />
                                  ))}
                              </div>
                            );
                          })}
                      </div>
                    );
                  })
                )}
              </div>
            </>
          )}

          {error && (
            <Alert variant={needsPermission ? "warning" : "destructive"} className="min-w-0 break-all">
              <AlertDescription className="min-w-0 break-all">
                <div className="min-w-0 break-all">{error}</div>
                {needsPermission && (
                  <div className="mt-2 space-y-2">
                    <div className="rounded-md border bg-muted/60 p-3 text-xs text-muted-foreground">
                      <p className="mb-1 font-medium text-foreground">{t("如何授权（只需 3 步）：")}</p>
                      <ol className="list-decimal space-y-1 pl-4">
                        <li>{t("点击下方「打开完全磁盘访问」")}</li>
                        <li>
                          {t("把")} <b>workbuddy-switch.app</b> 从 Finder 拖进面板列表（即使没提示框也直接拖），
                          打开它的开关
                        </li>
                        <li>{t("授权后这里会自动检测到，无需其他操作")}</li>
                      </ol>
                    </div>
                    <div className="flex flex-wrap gap-2">
                      <Button variant="outline" size="sm" onClick={openPermissionSettings}>
                        <ExternalLink />
                        {t("打开完全磁盘访问")}
                      </Button>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => void api.revealAppInFinder()}
                      >
                        {t("在 Finder 中显示")}
                      </Button>
                      <Button variant="secondary" size="sm" onClick={runPermissionCheck}>
                        {t("立即检测")}
                      </Button>
                    </div>
                  </div>
                )}
                {permCheck && <div className="mt-2 text-xs">{permCheck}</div>}
              </AlertDescription>
            </Alert>
          )}
        </div>

        <DialogFooter className="shrink-0">
          <Button variant="outline" onClick={() => changeOpen(false)} disabled={busy}>
            {t("取消")}
          </Button>
          <Button onClick={doSwitch} disabled={busy || loadingSessions || (copySessions && copyCount === 0)}>
            {busy ? t("切换中…") : t("确认切换")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

type FolderGroup = { key: string; label: string; sessions: Session[] };
type KindGroup = {
  key: "task" | "space";
  label: string;
  count: number;
  sessions: Session[];
  folders?: FolderGroup[];
};

function selectionState(sessions: Session[], selected: Set<string>) {
  const ids = sessions.map((s) => s.id);
  const n = ids.filter((id) => selected.has(id)).length;
  return { allOn: n === ids.length && ids.length > 0, someOn: n > 0 && n < ids.length };
}

function TreeCheckbox({
  allOn,
  someOn,
  onChange,
  ariaLabel,
}: {
  allOn: boolean;
  someOn: boolean;
  onChange: () => void;
  ariaLabel: string;
}) {
  return (
    <input
      type="checkbox"
      className="size-3.5 shrink-0 accent-primary"
      checked={allOn}
      ref={(el) => {
        if (el) el.indeterminate = someOn;
      }}
      onChange={onChange}
      aria-label={ariaLabel}
    />
  );
}

function SessionPickRow({
  session,
  checked,
  indentClass,
  onToggle,
}: {
  session: Session;
  checked: boolean;
  indentClass: string;
  onToggle: () => void;
}) {
  return (
    <label
      className={`flex cursor-pointer items-center gap-2.5 rounded-md py-1.5 pr-2 hover:bg-accent/50 ${indentClass}`}
    >
      <input
        type="checkbox"
        className="size-3.5 shrink-0 accent-primary"
        checked={checked}
        onChange={onToggle}
      />
      <span className="min-w-0 flex-1 truncate text-sm" title={session.title}>
        {session.title}
      </span>
      {session.hasHistory && (
        <Badge variant="outline" className="shrink-0 text-[10px]">
          {t("有正文")}
        </Badge>
      )}
    </label>
  );
}

/** WorkBuddy 侧栏文件夹名：cwd 最后一段。 */
function sessionFolderLabel(cwd: string): string {
  const normalized = cwd.trim().replace(/[\\/]+$/, "");
  if (!normalized) return t("未分组");
  const parts = normalized.split(/[\\/]/);
  return parts[parts.length - 1] || normalized;
}

/** 按工作目录分组，文件夹顺序跟会话一样按最近活动排。 */
function groupSessionsByFolder(sessions: Session[]): FolderGroup[] {
  const groups = new Map<string, Session[]>();
  const order: string[] = [];
  for (const session of sessions) {
    const key = session.cwd.trim() || "__none__";
    let list = groups.get(key);
    if (!list) {
      list = [];
      groups.set(key, list);
      order.push(key);
    }
    list.push(session);
  }
  return order.map((key) => ({
    key,
    label: key === "__none__" ? "未分组" : sessionFolderLabel(key),
    sessions: groups.get(key) ?? [],
  }));
}

/** 对齐 WorkBuddy 侧栏：任务（playground）平铺，空间按文件夹分组。 */
function buildSessionTree(sessions: Session[]): KindGroup[] {
  const tasks = sessions.filter((s) => s.isPlayground);
  const spaces = sessions.filter((s) => !s.isPlayground);
  const groups: KindGroup[] = [];
  if (tasks.length > 0) {
    groups.push({ key: "task", label: t("任务"), count: tasks.length, sessions: tasks });
  }
  if (spaces.length > 0) {
    const folders = groupSessionsByFolder(spaces);
    groups.push({
      key: "space",
      label: t("空间"),
      count: folders.length,
      sessions: spaces,
      folders,
    });
  }
  return groups;
}
