import { t } from "@/lib/i18n";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import {
  Columns3,
  Download,
  FileDown,
  FileUp,
  Loader2,
  QrCode,
  RefreshCw,
  Rows3,
  Terminal,
} from "lucide-react";

import { AccountCard } from "@/components/account-card";
import { DemoAction } from "@/components/demo-action";
import { CodeBuddyCnIdeMark, CodeBuddyMark, WorkBuddyMark } from "@/components/product-marks";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { ExportAccountsDialog } from "@/components/export-accounts-dialog";
import { ImportAccountsDialog } from "@/components/import-accounts-dialog";
import { OAuthLoginDialog } from "@/components/oauth-login-dialog";
import { SwitchAccountDialog } from "@/components/switch-account-dialog";
import * as api from "@/lib/api";
import { EDITIONS, editionLabel, isInternational, accountGroupLabel, type AccountMeta, type AppStatus, type CheckinConfig, type CreditExpiry, type TravelConfig, type TravelStatus } from "@/lib/types";
import { cn } from "@/lib/utils";
import { useAccountsStore } from "@/stores/accounts";

function expiringSoonAmount(credit?: CreditExpiry): number {
  return credit?.ok ? credit.expiringSoonRemaining ?? 0 : 0;
}

function hasExpiringSoonCredits(credit?: CreditExpiry): boolean {
  return credit?.ok === true && expiringSoonAmount(credit) > 0;
}

function soonestRelevantExpiry(credit?: CreditExpiry): number {
  const soonestExpiringCredit = (credit?.resources ?? [])
    .filter((resource) => resource.remaining > 0 && resource.expiringSoon && resource.expireAt != null)
    .map((resource) => resource.expireAt as number)
    .reduce((soonest, expireAt) => Math.min(soonest, expireAt), Number.POSITIVE_INFINITY);
  return Number.isFinite(soonestExpiringCredit)
    ? soonestExpiringCredit
    : credit?.soonestExpireAt ?? Number.POSITIVE_INFINITY;
}

function creditPriorityRank(credit?: CreditExpiry): number {
  if (!credit?.ok) return 3;
  if (hasExpiringSoonCredits(credit)) return 0;
  if (credit.expired) return 1;
  return 2;
}

/**
 * 账号是不是「该版本客户端的当前登录账号」。
 *
 * 两个版本各有自己的鉴权文件（`workbuddy-desktop.info` / `workbuddy-desktop-ai.info`），
 * 所以国际版要比 `currentInternational`、国内版比 `current`。
 * 只比 `current` 的话，国际版卡片永远显示「设为当前」——2026-10-02 修的 bug。
 */
function isWorkbuddyCurrent(account: AccountMeta, status: AppStatus | null | undefined): boolean {
  const current = isInternational(account) ? status?.currentInternational : status?.current;
  if (!current) return false;
  return Boolean(
    (current.uid && (account.uid === current.uid || account.id === current.uid)) ||
      (current.email && account.email === current.email),
  );
}

/** 并行查询今日签到；失败的账号不写入，由调用方保留原值。 */
async function fetchTodayCheckinMap(
  accountIds: string[],
  isStale?: () => boolean,
): Promise<Record<string, boolean>> {
  const entries = await Promise.all(
    accountIds.map(async (id) => {
      try {
        const res = await api.getCheckinStatus(id);
        if (isStale?.() || !res.ok) return null;
        return [id, res.todayCheckedIn] as const;
      } catch {
        return null;
      }
    }),
  );
  const next: Record<string, boolean> = {};
  for (const entry of entries) {
    if (entry) next[entry[0]] = entry[1];
  }
  return next;
}

/** 并行查询各账号今日旅行状态；失败的账号不写入，由调用方保留原值。 */
async function fetchTravelMap(
  accountIds: string[],
  isStale?: () => boolean,
): Promise<Record<string, TravelStatus>> {
  const entries = await Promise.all(
    accountIds.map(async (id) => {
      try {
        const res = await api.getTravelStatus(id);
        if (isStale?.()) return null;
        return [id, res] as const;
      } catch {
        return null;
      }
    }),
  );
  const next: Record<string, TravelStatus> = {};
  for (const entry of entries) {
    if (entry) next[entry[0]] = entry[1];
  }
  return next;
}

export default function AccountsPage() {
  const {
    accounts,
    status,
    loading,
    error,
    fetchAll,
    deleteAccount,
    importLocal,
    creditMap,
    creditLoadingMap,
    creditUpdatedAtMap,
    refreshingCredits,
    ensureCredits,
    refreshCredits,
    setAccountGroupLocal,
    clientStatus,
    setClientStatus,
  } = useAccountsStore();
  const [oauthOpen, setOauthOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [switchAccount, setSwitchAccount] = useState<AccountMeta | null>(null);
  const [importing, setImporting] = useState(false);
  const [autoCheckinConfig, setAutoCheckinConfig] = useState<CheckinConfig | null>(null);
  const [autoCheckinSaving, setAutoCheckinSaving] = useState(false);
  /** 账号 id -> 今日是否已签到（undefined=查询中/未知） */
  const [checkinMap, setCheckinMap] = useState<Record<string, boolean>>({});
  const [autoTravelConfig, setAutoTravelConfig] = useState<TravelConfig | null>(null);
  const [autoTravelSaving, setAutoTravelSaving] = useState(false);
  /** 账号 id -> 今日旅行状态（undefined=查询中/未知） */
  const [travelMap, setTravelMap] = useState<Record<string, TravelStatus>>({});
  /**
   * 客户端状态来自 store（不是局部 state）：账号页重挂载时先按上次结果渲染，
   * 不会先闪一下「未接入」再改口（上游 issue #84）。
   */
  const { codebuddyCli, codebuddyCnIde } = clientStatus;
  const [codebuddyCliSwitchingId, setCodebuddyCliSwitchingId] = useState<string | null>(null);
  const [codebuddyCnIdeSwitchingId, setCodebuddyCnIdeSwitchingId] = useState<string | null>(null);
  const [installingCodebuddyCli, setInstallingCodebuddyCli] = useState(false);
  /** 刷新按钮触发的批量签到进行中 */
  const [checkinAllRunning, setCheckinAllRunning] = useState(false);
  /** 接入/升级 CLI helper 确认框 */
  const [installConfirmOpen, setInstallConfirmOpen] = useState(false);
  /** 删除账号确认目标（null=关闭） */
  const [deleteTarget, setDeleteTarget] = useState<AccountMeta | null>(null);
  /** 紧凑模式：卡片更小、同屏更多列；默认开启，持久化到 localStorage */
  const [compact, setCompact] = useState<boolean>(() => {
    try {
      return localStorage.getItem("wb-switch.compact") !== "0";
    } catch {
      return true;
    }
  });

  /**
   * 档位标签页：国内版 / 国际版。
   *
   * 两个版本是**两套独立登录态**（不同认证文件、不同进程、不同域名），
   * 混在一列里看会互相干扰（账号数、签到状态、可做的操作都不一样），
   * 所以按档位分开展示。默认国内版，持久化到 localStorage。
   */
  const [editionTab, setEditionTab] = useState<string>(() => {
    try {
      // `?tab=international` 直接落到国际版标签页（截图 / 演示用，和缓存迁移页 `?split=1` 一个约定）
      const forced = new URLSearchParams(window.location.search).get("tab");
      if (forced === "international" || forced === "domestic") return forced;
      const saved = localStorage.getItem("wb-switch.edition-tab");
      return saved === "international" ? "international" : "domestic";
    } catch {
      return "domestic";
    }
  });

  function switchEditionTab(next: string) {
    setEditionTab(next);
    try {
      localStorage.setItem("wb-switch.edition-tab", next);
    } catch {
      /* 存储不可用时静默 */
    }
  }

  function toggleCompact() {
    setCompact((value) => {
      const next = !value;
      try {
        localStorage.setItem("wb-switch.compact", next ? "1" : "0");
      } catch {
        /* 存储不可用时静默 */
      }
      return next;
    });
  }

  useEffect(() => {
    void fetchAll();
  }, [fetchAll]);

  useEffect(() => {
    let cancelled = false;
    void api
      .getAutoCheckinConfig()
      .then((config) => {
        if (!cancelled) setAutoCheckinConfig(config);
      })
      .catch((e) => {
        if (!cancelled) {
          toast.error(t("自动签到配置加载失败"), { description: api.asError(e) });
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    void api
      .getAutoTravelConfig()
      .then((config) => {
        if (!cancelled) setAutoTravelConfig(config);
      })
      .catch((e) => {
        if (!cancelled) {
          toast.error(t("自动旅行配置加载失败"), { description: api.asError(e) });
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  /** 首次启动自动导入本机账号（本会话只尝试一次，无本机账号时静默） */
  const autoImportTried = useRef(false);
  useEffect(() => {
    if (autoImportTried.current || loading || accounts.length > 0) return;
    autoImportTried.current = true;
    void importLocal()
      .then(() => void fetchAll())
      .catch(() => {
        /* 本机无 WorkBuddy 登录态时静默，不打扰用户 */
      });
  }, [accounts.length, loading, importLocal, fetchAll]);

  async function refreshCodebuddyCliStatus() {
    try {
      setClientStatus({ codebuddyCli: await api.getCodebuddyCliStatus() });
    } catch {
      setClientStatus({ codebuddyCli: null });
    }
  }

  async function refreshCodebuddyCnIdeStatus() {
    try {
      setClientStatus({ codebuddyCnIde: await api.getCodebuddyCnIdeStatus() });
    } catch {
      setClientStatus({ codebuddyCnIde: null });
    }
  }

  useEffect(() => {
    let cancelled = false;

    /** 读客户端状态：只读本地状态文件与进程，不碰钥匙串，所以不必等下面的登录探测。 */
    async function refreshClientStatuses() {
      if (cancelled) return;
      await refreshCodebuddyCliStatus();
      if (cancelled) return;
      await refreshCodebuddyCnIdeStatus();
    }

    void (async () => {
      // 状态刷新与登录探测**并行**起跑：探测要读钥匙串 / Safe Storage / 注册表 / 进程，
      // 慢的时候好几秒；排在状态刷新前面会让「已接入」迟迟不显示（上游 issue #84）。
      const statuses = refreshClientStatuses();
      if (!api.isDemoMode()) {
        try {
          await api.detectCodebuddyCnIdeAccount();
        } catch {
          /* 未登录或钥匙串拒绝时静默，下面仍拉安装/运行状态 */
        }
      }
      await statuses;
      // 探测命中账号时后端会把「当前账号」写回本地状态，再读一次让高亮跟上。
      if (!cancelled) await refreshClientStatuses();
    })();
    return () => {
      cancelled = true;
    };
  }, [accounts.length]);

  // 账号列表变化后并行查询各账号今日签到状态
  useEffect(() => {
    if (!accounts.length) return;
    let cancelled = false;
    void fetchTodayCheckinMap(
      accounts.map((account) => account.id),
      () => cancelled,
    ).then((next) => {
      if (!cancelled && Object.keys(next).length > 0) {
        setCheckinMap((prev) => ({ ...prev, ...next }));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [accounts]);

  async function loadTravelMap(accountIds: string[], isStale?: () => boolean) {
    const next = await fetchTravelMap(accountIds, isStale);
    if (!isStale?.() && Object.keys(next).length > 0) {
      setTravelMap((prev) => ({ ...prev, ...next }));
    }
  }

  // 账号列表变化后并行查询旅行状态；后台领取后每 60 秒再拉一次，避免卡片停在「旅行中」。
  useEffect(() => {
    if (!accounts.length) return;
    let cancelled = false;
    const ids = accounts.map((account) => account.id);
    void loadTravelMap(ids, () => cancelled);
    const timer = window.setInterval(() => {
      void loadTravelMap(ids, () => cancelled);
    }, 60_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [accounts]);

  // 只给尚未缓存的账号拉积分；切回首页不重复请求。点「刷新积分」才强制更新。
  useEffect(() => {
    if (!accounts.length) return;
    void ensureCredits(accounts.map((account) => account.id));
  }, [accounts, ensureCredits]);

  async function onImport() {
    setImporting(true);
    try {
      // 按当前标签页导入，避免在国际版页签下导入国内版登录态造成困惑
      const acc = await importLocal(editionTab);
      toast.success(t("{p0}账号已导入", { p0: (editionLabel(editionTab)) }), {
        description: acc.nickname || acc.email || acc.id,
      });
    } catch (e) {
      toast.error(t("{p0}导入失败", { p0: (editionLabel(editionTab)) }), { description: api.asError(e) });
    } finally {
      setImporting(false);
    }
  }

  async function onAutoCheckinChange(enabled: boolean) {
    if (!autoCheckinConfig || autoCheckinSaving) return;
    const previous = autoCheckinConfig;
    const next = { ...previous, enabled };
    setAutoCheckinConfig(next);
    setAutoCheckinSaving(true);
    try {
      setAutoCheckinConfig(await api.saveAutoCheckinConfig(next));
    } catch (e) {
      setAutoCheckinConfig(previous);
      toast.error(t("自动签到设置保存失败"), { description: api.asError(e) });
    } finally {
      setAutoCheckinSaving(false);
    }
  }

  async function onAutoTravelChange(enabled: boolean) {
    if (!autoTravelConfig || autoTravelSaving) return;
    const previous = autoTravelConfig;
    const next = { ...previous, enabled };
    setAutoTravelConfig(next);
    setAutoTravelSaving(true);
    try {
      setAutoTravelConfig(await api.saveAutoTravelConfig(next));
      if (enabled) {
        toast.success(t("自动旅行已开启"), { description: t("正在按官方状态派发或领取") });
        window.setTimeout(() => {
          void loadTravelMap(accounts.map((account) => account.id));
        }, 2500);
      }
    } catch (e) {
      setAutoTravelConfig(previous);
      toast.error(t("自动旅行设置保存失败"), { description: api.asError(e) });
    } finally {
      setAutoTravelSaving(false);
    }
  }

  /** 导出完成提示（含安全提醒）。 */
  function onExported(count: number) {
    const text = t("已导出 {p0} 个账号。文件含登录 token，等同密码，请勿上传网盘或发送给他人。", { p0: (count) });
    toast.success(t("导出成功"), { description: text });
  }

  /** 导入完成提示：计数 + token 可能过期提醒，并刷新列表。 */
  function onImported(result: {
    imported: number;
    skipped: number;
    overwritten: number;
    encrypted?: number;
  }) {
    void fetchAll();
    const overwriteText = result.overwritten > 0 ? t("（覆盖 {p0} 个）", { p0: (result.overwritten) }) : "";
    // 加密凭据只能切换：刷新 token / 签到 / 积分查询都要明文，导完就说清楚，别让用户等报错。
    const encryptedText =
      result.encrypted && result.encrypted > 0
        ? t(" 其中 {p0} 个是加密凭据，只能用于切换账号（刷新/签到/积分需要重新登录）。", { p0: (result.encrypted) })
        : "";
    const text = t("已导入 {p0} 个{p1}，跳过 {p2} 个。token 可能已过期，切换后可能需要重新登录。{p3}", { p0: (result.imported), p1: (overwriteText), p2: (result.skipped), p3: (encryptedText) });
    toast.success(t("导入成功"), { description: text });
  }

  async function onDelete(a: AccountMeta) {
    // 桌面 App（Tauri WebView）不支持 window.confirm，改用 Dialog 确认
    setDeleteTarget(a);
  }

  async function confirmDelete() {
    if (!deleteTarget) return;
    const a = deleteTarget;
    setDeleteTarget(null);
    try {
      await deleteAccount(a.id);
      toast.success(t("账号已删除"));
    } catch (e) {
      toast.error(t("删除失败"), { description: api.asError(e) });
    }
  }

  /** 设置账号分组（桌面端 / 反代API / 未分组）。 */
  async function onSetGroup(a: AccountMeta, group: string) {
    try {
      await api.setAccountGroup(a.id, group);
      setAccountGroupLocal(a.id, group);
      toast.success(t("分组已更新"), {
        description: `${a.nickname || a.email || a.id} → ${accountGroupLabel(group)}`,
      });
    } catch (e) {
      toast.error(t("分组设置失败"), { description: api.asError(e) });
    }
  }

  async function onCheckin(a: AccountMeta) {
    try {
      const res = await api.checkin(a.id);
      const label =
        res.result === "success"
          ? t("签到成功")
          : res.result === "already"
            ? t("今天已签到")
            : t("签到失败");
      const description = `${a.nickname || a.email || a.id}${res.error ? `：${res.error}` : ""}`;
      if (res.result === "error") toast.error(label, { description });
      else toast.success(label, { description });
      // 刷新该账号的今日签到状态
      try {
        const st = await api.getCheckinStatus(a.id);
        if (st.ok) setCheckinMap((prev) => ({ ...prev, [a.id]: st.todayCheckedIn }));
      } catch {
        /* ignore */
      }
      void fetchAll();
      // 签到成功/已签到会带来积分变动，force 刷新该账号积分
      if (res.result !== "error") void refreshCredits([a.id]);
    } catch (e) {
      toast.error(t("签到失败"), { description: api.asError(e) });
    }
  }

  async function onRefresh(a: AccountMeta) {
    try {
      const res = await api.refreshAccountToken(a.id);
      const label = a.nickname || a.email || a.id;
      if (res.needsRelogin) {
        toast.error(t("Token 刷新失败"), { description: t("{p0}：需重新登录{p1}", { p0: (label), p1: (res.needsReloginReason ? `（${res.needsReloginReason}）` : "") }) });
      } else {
        toast.success(t("Token 已刷新"), { description: label });
      }
      void fetchAll();
    } catch (e) {
      toast.error(t("Token 刷新失败"), { description: api.asError(e) });
    }
  }

  /**
   * 刷新按钮：先跑一轮批量签到并重查今日签到状态，再强制刷新**当前档位**账号积分。
   *
   * 国际版没有签到接口，所以国际版标签页下跳过签到，只刷新积分。
   */
  async function onRefreshCredits() {
    const scope = editionAccounts;
    if (!scope.length || refreshingCredits || checkinAllRunning) return;
    const checkinAvailable = editionTab !== "international";
    setCheckinAllRunning(true);
    try {
      if (checkinAvailable) {
        try {
          const res = await api.checkinAll();
          const entries = res.accounts ?? [];
          const success = entries.filter((e) => e.result === "success").length;
          const already = entries.filter((e) => e.result === "already").length;
          const failed = entries.filter((e) => e.result === "error").length;
          // 国际版账号会被后端标记为 unsupported，不计入失败
          const considered = entries.filter((e) => e.result !== "unsupported").length;
          const parts: string[] = [];
          if (success > 0) parts.push(t("{p0} 个签到成功", { p0: (success) }));
          if (already > 0) parts.push(t("{p0} 个已签到", { p0: (already) }));
          if (failed > 0) parts.push(t("{p0} 个失败", { p0: (failed) }));
          const summary = parts.length > 0 ? parts.join("，") : t("无账号需要签到");
          if (considered > 0 && failed === considered) {
            toast.error(t("签到失败"), { description: summary });
          } else {
            toast.success(t("签到完成"), { description: summary });
          }
          // 批量签到后重查全部账号的今日签到状态，无需切换页面即反映最新结果
          const next = await fetchTodayCheckinMap(accounts.map((account) => account.id));
          if (Object.keys(next).length > 0) {
            setCheckinMap((prev) => ({ ...prev, ...next }));
          }
        } catch (e) {
          toast.error(t("批量签到失败"), { description: api.asError(e) });
        }
      }
      await refreshCredits(scope.map((account) => account.id));
      if (checkinAvailable) {
        await loadTravelMap(scope.map((account) => account.id));
        toast.success(t("积分到期情况已刷新"));
      } else {
        toast.success(t("国际版积分已刷新"));
      }
    } finally {
      setCheckinAllRunning(false);
    }
  }

  async function onSwitchCodebuddyCli(account: AccountMeta) {
    if (codebuddyCliSwitchingId !== null) return;
    setCodebuddyCliSwitchingId(account.id);
    const toastId = toast.loading(t("正在切换 CodeBuddy CLI…"), {
      description: t("正在将默认账号设为 {p0}", { p0: (account.nickname || account.email || account.id) }),
    });
    try {
      const result = await api.switchCodebuddyCliAccount(account.id);
      await refreshCodebuddyCliStatus();
      toast.success(t("CodeBuddy CLI 默认账号已更新"), {
        id: toastId,
        description: `${account.nickname || account.email || account.id}：${result.message || t("配置已更新")}`,
      });
    } catch (error) {
      toast.error(t("CodeBuddy CLI 切换失败"), {
        id: toastId,
        description: api.asError(error),
      });
    } finally {
      setCodebuddyCliSwitchingId(null);
    }
  }

  async function onSwitchCodebuddyCnIde(account: AccountMeta) {
    if (codebuddyCnIdeSwitchingId !== null) return;
    setCodebuddyCnIdeSwitchingId(account.id);
    const toastId = toast.loading(t("正在切换 CodeBuddy IDE…"), {
      description: t("将注入凭证并重启 CodeBuddy IDE"),
    });
    try {
      const result = await api.switchCodebuddyCnIdeAccount(account.id, true);
      await refreshCodebuddyCnIdeStatus();
      toast.success(t("CodeBuddy IDE 已切换"), {
        id: toastId,
        description: result.message || result.account,
      });
    } catch (error) {
      toast.error(t("CodeBuddy IDE 切换失败"), {
        id: toastId,
        description: api.asError(error),
      });
    } finally {
      setCodebuddyCnIdeSwitchingId(null);
    }
  }

  async function onInstallCodebuddyCli() {
    // 桌面 App（Tauri WebView）不支持 window.confirm，改用 Dialog 确认
    setInstallConfirmOpen(true);
  }

  async function confirmInstallCodebuddyCli() {
    setInstallConfirmOpen(false);
    setInstallingCodebuddyCli(true);
    try {
      const result = await api.installCodebuddyCliHelper();
      toast.success(t("CodeBuddy CLI 接入已更新"), { description: result.message });
      await refreshCodebuddyCliStatus();
    } catch (error) {
      toast.error(t("CodeBuddy CLI 接入失败"), { description: api.asError(error) });
    } finally {
      setInstallingCodebuddyCli(false);
    }
  }

  /** 各档位账号数（标签页角标）。 */
  const editionCounts: Record<string, number> = { domestic: 0, international: 0 };
  for (const a of accounts) {
    editionCounts[isInternational(a) ? "international" : "domestic"] += 1;
  }
  /** 当前标签页展示的账号；排序与「建议优先」都只看本档位，避免跨版本干扰。 */
  const editionAccounts = accounts.filter(
    (a) => isInternational(a) === (editionTab === "international"),
  );
  const creditOrderingReady =
    editionAccounts.length > 0 &&
    editionAccounts.every((account) => Boolean(creditMap[account.id]) && !creditLoadingMap[account.id]);
  const orderedAccounts = creditOrderingReady
    ? editionAccounts
        .map((account, index) => ({ account, index }))
        .sort((left, right) => {
          const leftCredit = creditMap[left.account.id];
          const rightCredit = creditMap[right.account.id];
          const rankDifference = creditPriorityRank(leftCredit) - creditPriorityRank(rightCredit);
          if (rankDifference !== 0) return rankDifference;

          const leftExpiry = soonestRelevantExpiry(leftCredit);
          const rightExpiry = soonestRelevantExpiry(rightCredit);
          if (leftExpiry !== rightExpiry) return leftExpiry - rightExpiry;

          const amountDifference = expiringSoonAmount(rightCredit) - expiringSoonAmount(leftCredit);
          if (amountDifference !== 0) return amountDifference;
          return left.index - right.index;
        })
        .map(({ account }) => account)
    : editionAccounts;
  const priorityAccountId =
    creditOrderingReady
      ? orderedAccounts.find((account) => hasExpiringSoonCredits(creditMap[account.id]))?.id
      : undefined;
  const cliCurrentAccountId = codebuddyCli?.activeAccountId;
  /** 头部那行「当前账号」要跟着标签页走：两个版本各有一份鉴权文件。 */
  const currentSummary =
    editionTab === "international" ? status?.currentInternational : status?.current;
  /**
   * 鉴权文件里的昵称/手机号是加密信封（后端收敛成 null），所以拿 uid 回账号库换回显示名，
   * 否则这一行只能显示一串 UUID。
   */
  const workbuddyCurrentName = (() => {
    if (!currentSummary) return t("未登录");
    const uid = currentSummary.uid;
    const matched = uid ? accounts.find((a) => a.uid === uid || a.id === uid) : undefined;
    return matched?.nickname || currentSummary.nickname || currentSummary.email || uid || t("未知账号");
  })();
  const codebuddyCurrentName = codebuddyCli?.configured
    ? codebuddyCli.activeAccountName || t("未检测到")
    : t("尚未接入");
  const cnIdeCurrentAccountId = codebuddyCnIde?.activeAccountId;
  const cnIdeCurrentName = codebuddyCnIde?.installed
    ? codebuddyCnIde.activeAccountName || t("未检测到")
    : t("未安装");
  const codebuddyUsesSettingsEnv = codebuddyCli?.authMode === "settings-env";
  return (
    <div className="mx-auto w-full max-w-[1180px] px-6 py-8 sm:px-8 sm:py-9">
      <header className="mb-6">
        <div className="flex items-start justify-between gap-4">
          <div className="min-w-0">
            <h1 className="text-[28px] font-semibold tracking-tight">{t("账号管理")}</h1>
            <p className="mt-2 text-sm leading-6 text-muted-foreground">
              {t("统一管理 WorkBuddy（国内版 / 国际版）、CodeBuddy IDE 与 CodeBuddy CLI 账号、积分和签到状态。")}
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-4 pt-1">
            <div className="flex items-center gap-2.5">
              <span className="group relative inline-flex cursor-default">
                <span
                  className={
                    status?.running
                      ? "inline-flex rounded-[22%] bg-primary p-[2px] shadow-sm shadow-primary/40"
                      : "inline-flex rounded-[22%] bg-muted-foreground/30 p-[2px]"
                  }
                >
                  <WorkBuddyMark size={28} />
                </span>
                <span className="pointer-events-none absolute right-0 top-full z-50 mt-2 hidden whitespace-nowrap rounded-md bg-popover px-2.5 py-1.5 text-xs text-popover-foreground shadow-lg ring-1 ring-black/5 group-hover:block">
                  WorkBuddy：{status?.running ? t("运行中") : t("未运行")} · 当前账号：{workbuddyCurrentName}
                </span>
              </span>
              <span className="group relative inline-flex cursor-default">
                <span
                  className={
                    codebuddyCnIde?.installed
                      ? "inline-flex rounded-[22%] bg-primary p-[2px] shadow-sm shadow-primary/40"
                      : "inline-flex rounded-[22%] bg-muted-foreground/30 p-[2px]"
                  }
                >
                  <CodeBuddyCnIdeMark size={28} />
                </span>
                <span className="pointer-events-none absolute right-0 top-full z-50 mt-2 hidden whitespace-nowrap rounded-md bg-popover px-2.5 py-1.5 text-xs text-popover-foreground shadow-lg ring-1 ring-black/5 group-hover:block">
                  CodeBuddy IDE：{codebuddyCnIde?.installed ? (codebuddyCnIde.running ? t("运行中") : t("已接入")) : t("未接入")} · 当前账号：{cnIdeCurrentName}
                </span>
              </span>
              <span className="group relative inline-flex cursor-default">
                <span
                  className={
                    codebuddyCli?.configured
                      ? "inline-flex rounded-[22%] bg-primary p-[2px] shadow-sm shadow-primary/40"
                      : "inline-flex rounded-[22%] bg-muted-foreground/30 p-[2px]"
                  }
                >
                  <CodeBuddyMark size={28} />
                </span>
                <span className="pointer-events-none absolute right-0 top-full z-50 mt-2 hidden whitespace-nowrap rounded-md bg-popover px-2.5 py-1.5 text-xs text-popover-foreground shadow-lg ring-1 ring-black/5 group-hover:block">
                  CodeBuddy CLI：{codebuddyCli?.migrationRequired ? t("需升级") : codebuddyCli?.configured ? t("已接入") : t("未接入")} · 当前账号：{codebuddyCurrentName}
                </span>
              </span>
            </div>
          </div>
        </div>
      </header>

      <div className="relative mb-6 overflow-visible rounded-2xl border border-border bg-muted/30 px-5 py-5 shadow-[0_6px_20px_rgba(15,23,42,.025)]">
        <div className="pointer-events-none absolute inset-0 overflow-hidden rounded-2xl">
          <div className="absolute -right-12 -top-20 size-44 rounded-full border-[28px] border-slate-400/[0.035]" />
        </div>
        <div className="relative flex flex-wrap items-center gap-x-5 gap-y-4">
          <div className="min-w-[190px] flex-1">
            <h2 className="text-sm font-semibold text-foreground">{t("添加与迁移账号")}</h2>
            <p className="mt-1 text-xs leading-5 text-muted-foreground">
              {t("当前目标版本：")}<span className="font-medium text-foreground">{editionLabel(editionTab)}</span>
            </p>
          </div>
          <div className="flex flex-wrap items-center gap-2.5">
            <DemoAction>
              <Button
                className="h-10 bg-primary px-4 text-primary-foreground shadow-sm hover:bg-primary/90"
                onClick={() => setOauthOpen(true)}
              >
                <QrCode />扫码添加（{editionLabel(editionTab)}）
              </Button>
            </DemoAction>
            <DemoAction>
              <Button className="h-10 px-4" onClick={onImport} disabled={importing} variant="outline">
                {importing ? <Loader2 className="animate-spin" /> : <Download />}
                导入{editionLabel(editionTab)}账号
              </Button>
            </DemoAction>
          </div>
          <div className="flex items-center gap-1">
            <DemoAction>
              <Button variant="ghost" size="sm" className="h-9 px-2.5" onClick={() => setImportOpen(true)} title={t("从备份文件导入账号")}>
                <FileUp />{t("导入备份")}
              </Button>
            </DemoAction>
            <DemoAction>
              <Button variant="ghost" size="sm" className="h-9 px-2.5" onClick={() => setExportOpen(true)} disabled={accounts.length === 0} title="导出账号备份">
                <FileDown />{t("导出")}
              </Button>
            </DemoAction>
          </div>
        </div>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertTitle>{t("加载失败")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {codebuddyCli &&
        (!codebuddyCli.configured ||
          (!codebuddyUsesSettingsEnv && !codebuddyCli.helperSupportsAccountIds) ||
          codebuddyCli.migrationRequired ||
          codebuddyCli.syncPending ||
          codebuddyCli.syncInProgress) && (
        <Alert className="mb-4">
          <Terminal />
          <AlertTitle>{t("CodeBuddy CLI 接入")}</AlertTitle>
          <AlertDescription>
            <p>
              {codebuddyUsesSettingsEnv
                ? codebuddyCli.environmentOverride
                  ? t("检测到进程环境变量 CODEBUDDY_AUTH_TOKEN。它会覆盖 settings.json；请先从 Windows 用户或系统环境变量中删除它，再重启本应用与 CodeBuddy CLI。")
                  : codebuddyCli.syncInProgress
                    ? t("认证正在同步（保活刷新刚写入新 Token，稍候会自动完成），无需操作。")
                    : codebuddyCli.syncPending
                      ? t("Windows CLI 认证配置与当前账号 Token 已脱节。点击更新认证后写入最新 Token；当前运行会话不会切换，请由 ACP 重新加载会话或重启 CLI 后生效。")
                      : codebuddyCli.migrationRequired
                        ? t("检测到旧版 Windows helper 配置。接入后会改用 settings.json 的 env.CODEBUDDY_AUTH_TOKEN，不再执行 helper。")
                        : t("Windows 使用 CodeBuddy settings.json 中的认证 Token；切换或保活刷新后会自动更新。当前运行会话不会切换，请由 ACP 重新加载会话或重启 CLI 后生效。")
                  : codebuddyCli.migrationRequired
                    ? t("检测到旧版 helper，请先升级；升级前不会将 CLI 切换显示为已验证。")
                    : codebuddyCli.configured
                      ? t("当前 helper 仍按旧索引读取账号；升级后将按账号 ID 独立切换，账号增删也不会错位。")
                      : t("WorkBuddy 账号与积分功能可正常使用；如需从这里切换 CodeBuddy CLI 账号，点击下方按钮一键接入。")}
            </p>
            <DemoAction>
              <Button
                className="mt-2"
                size="sm"
                variant="outline"
                onClick={() => void onInstallCodebuddyCli()}
                disabled={installingCodebuddyCli}
              >
                {installingCodebuddyCli && <Loader2 className="animate-spin" />}
                {codebuddyUsesSettingsEnv
                  ? codebuddyCli.configured ? t("更新 CLI 认证") : t("接入 CLI")
                  : codebuddyCli.configured || codebuddyCli.migrationRequired ? t("升级 CLI helper") : t("接入 CLI")}
              </Button>
            </DemoAction>
          </AlertDescription>
        </Alert>
      )}
      <section className="mt-7 min-w-0" aria-labelledby="accounts-list-title">
        <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <h2 id="accounts-list-title" className="text-base font-semibold tracking-tight">{t("账号")}</h2>
            {/* 档位切换：国内版 / 国际版 是两套独立登录态，分开展示 */}
            <div
              role="tablist"
              aria-label={t("客户端版本")}
              className="ml-1 inline-flex items-center gap-0.5 rounded-lg border border-border bg-muted/40 p-0.5"
            >
              {EDITIONS.map((e) => {
                const active = editionTab === e.value;
                return (
                  <button
                    key={e.value}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    onClick={() => switchEditionTab(e.value)}
                    className={cn(
                      "inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium transition-colors",
                      active
                        ? "bg-background text-foreground shadow-sm"
                        : "text-muted-foreground hover:text-foreground",
                    )}
                  >
                    {t(e.label)}
                    <span
                      className={cn(
                        "rounded-full px-1.5 text-[10px] tabular-nums",
                        active ? "bg-primary/10 text-primary" : "bg-muted text-muted-foreground",
                      )}
                    >
                      {editionCounts[e.value] ?? 0}
                    </span>
                  </button>
                );
              })}
            </div>
            <Badge
              variant="secondary"
              className="h-6 min-w-6 rounded-full border-0 px-1.5 text-[11px] tabular-nums text-muted-foreground shadow-none"
              aria-label={t("{p0} 个账号", { p0: (editionAccounts.length) })}
            >
              {editionAccounts.length}
            </Badge>
          </div>
          <TooltipProvider delayDuration={400}>
            <div className="ml-auto flex items-center gap-1">
              <div className="mr-1 flex items-center gap-2.5">
                <label htmlFor="accounts-auto-checkin" className="cursor-pointer text-xs font-medium text-muted-foreground">
                  {t("自动签到")}
                </label>
                <DemoAction>
                  <Switch
                    id="accounts-auto-checkin"
                    checked={autoCheckinConfig?.enabled ?? false}
                    disabled={!autoCheckinConfig || autoCheckinSaving}
                    onCheckedChange={(enabled) => void onAutoCheckinChange(enabled)}
                    aria-label={t("自动签到")}
                  />
                </DemoAction>
                {autoCheckinSaving && <Loader2 className="size-3.5 animate-spin text-muted-foreground" aria-label={t("正在保存自动签到设置")} />}
              </div>
              <div className="mr-1 flex items-center gap-2.5">
                <label htmlFor="accounts-auto-travel" className="cursor-pointer text-xs font-medium text-muted-foreground">
                  {t("自动旅行")}
                </label>
                <DemoAction>
                  <Switch
                    id="accounts-auto-travel"
                    checked={autoTravelConfig?.enabled ?? false}
                    disabled={!autoTravelConfig || autoTravelSaving}
                    onCheckedChange={(enabled) => void onAutoTravelChange(enabled)}
                    aria-label={t("自动旅行")}
                  />
                </DemoAction>
                {autoTravelSaving && <Loader2 className="size-3.5 animate-spin text-muted-foreground" aria-label={t("正在保存自动旅行设置")} />}
              </div>
              <Separator orientation="vertical" className="mx-2 h-5" />
              <Tooltip>
                <TooltipTrigger asChild>
                  <Button
                    variant="ghost"
                    size="icon"
                    className={cn("size-9 rounded-lg", compact && "bg-accent text-accent-foreground")}
                    onClick={toggleCompact}
                    aria-label={compact ? t("切换为宽松模式") : t("切换为紧凑模式")}
                  >
                    {compact ? <Rows3 /> : <Columns3 />}
                  </Button>
                </TooltipTrigger>
                <TooltipContent side="top">{compact ? t("切换为宽松模式") : t("切换为紧凑模式")}</TooltipContent>
              </Tooltip>
              <Tooltip>
                <TooltipTrigger asChild>
                  <span>
                    <DemoAction>
                      <Button
                        variant="ghost"
                        size="icon"
                        className="size-9 rounded-lg"
                        disabled={refreshingCredits || checkinAllRunning || editionAccounts.length === 0}
                        onClick={() => void onRefreshCredits()}
                        aria-label={editionTab === "international" ? "刷新国际版账号积分" : "签到并刷新全部账号积分"}
                      >
                        <RefreshCw className={refreshingCredits || checkinAllRunning ? "animate-spin" : undefined} />
                      </Button>
                    </DemoAction>
                  </span>
                </TooltipTrigger>
                <TooltipContent side="top">
                  {api.isDemoMode()
                    ? t("演示模式下不可操作")
                    : editionTab === "international"
                      ? t("国际版无签到接口，此处只刷新积分")
                      : t("签到并刷新全部账号积分")}
                </TooltipContent>
              </Tooltip>
            </div>
          </TooltipProvider>
        </div>
        {/* 国际版能力说明：这些限制在后端也有对应的档位门控 */}
        {editionTab === "international" && accounts.length > 0 && (
          <p className="mb-3 rounded-lg border border-border bg-muted/30 px-3.5 py-2.5 text-xs leading-5 text-muted-foreground">
            国际版（WorkBuddy AI）使用独立的认证文件与进程，切换只影响该版本。
            该档位<span className="font-medium text-foreground">{t("暂不支持")}</span>每日签到与成长中心（派猫猫）。
            会话共享 / 复制作用于国际版自己的会话库；积分与 Token 刷新走
            <code className="mx-1 rounded bg-background px-1">www.workbuddy.ai</code>。
          </p>
        )}
        {loading && accounts.length === 0 ? (
          <div className="flex items-center gap-2 py-16 text-sm text-muted-foreground">
            <Loader2 className="animate-spin" />
            {t("加载账号…")}
          </div>
        ) : editionAccounts.length === 0 ? (
          <div className="rounded-xl border border-dashed px-4 py-16 text-center text-sm text-muted-foreground">
            {accounts.length === 0
              ? t("暂无账号。点击上方按钮导入本机账号或扫码登录。")
              : t("暂无{p0}账号。切换上方版本标签查看另一版本，或点击「导入{p1}账号」/「OAuth 扫码添加」。", { p0: (editionLabel(editionTab)), p1: (editionLabel(editionTab)) })}
          </div>
        ) : (
          <div className={cn("grid min-w-0 items-start gap-5", compact ? "grid-cols-[repeat(auto-fit,minmax(min(100%,300px),1fr))]" : "grid-cols-[repeat(auto-fit,minmax(min(100%,340px),1fr))]")}>
            {orderedAccounts.map((a) => (
              <AccountCard
                key={a.id}
                account={a}
                compact={compact}
                onDelete={onDelete}
                onSwitch={setSwitchAccount}
                onSetGroup={onSetGroup}
                onCheckin={onCheckin}
                onRefresh={onRefresh}
                todayCheckedIn={checkinMap[a.id]}
                travelStatus={travelMap[a.id]}
                credit={creditMap[a.id]}
                creditLoading={creditLoadingMap[a.id]}
                creditUpdatedAt={creditUpdatedAtMap[a.id]}
                creditPriority={a.id === priorityAccountId}
                workbuddyActive={isWorkbuddyCurrent(a, status)}
                codebuddyCliConfigured={codebuddyCli?.configured && !codebuddyCli.migrationRequired && !codebuddyCli.syncPending}
                codebuddyCliActive={a.id === cliCurrentAccountId}
                codebuddyCliBusy={codebuddyCliSwitchingId !== null}
                onSwitchCodebuddyCli={onSwitchCodebuddyCli}
                codebuddyCliLoading={codebuddyCliSwitchingId === a.id}
                codebuddyCnIdeAvailable={Boolean(codebuddyCnIde?.installed)}
                codebuddyCnIdeActive={a.id === cnIdeCurrentAccountId}
                codebuddyCnIdeBusy={codebuddyCnIdeSwitchingId !== null}
                codebuddyCnIdeLoading={codebuddyCnIdeSwitchingId === a.id}
                onSwitchCodebuddyCnIde={onSwitchCodebuddyCnIde}
                featuresDisabled={false}
              />
            ))}
          </div>
        )}
      </section>

      <OAuthLoginDialog open={oauthOpen} onOpenChange={setOauthOpen} edition={editionTab} />
      <ExportAccountsDialog
        open={exportOpen}
        onOpenChange={setExportOpen}
        accounts={accounts}
        onExported={onExported}
      />
      <ImportAccountsDialog
        open={importOpen}
        onOpenChange={setImportOpen}
        onImported={onImported}
      />
      <SwitchAccountDialog
        open={switchAccount !== null}
        onOpenChange={(o) => {
          if (!o) setSwitchAccount(null);
        }}
        account={switchAccount}
        onDone={() => {
          void fetchAll();
          void refreshCodebuddyCliStatus();
          void refreshCodebuddyCnIdeStatus();
        }}
      />

      {/* 接入/升级 CLI 认证确认（桌面 App 不支持 window.confirm） */}
      <Dialog open={installConfirmOpen} onOpenChange={setInstallConfirmOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>
              {codebuddyUsesSettingsEnv
                ? t("更新 CodeBuddy CLI 认证")
                : codebuddyCli?.configured || codebuddyCli?.migrationRequired
                  ? t("升级 CodeBuddy CLI helper")
                  : t("接入 CodeBuddy CLI")}
            </DialogTitle>
            <DialogDescription>
              {codebuddyUsesSettingsEnv ? (
                <>
                  {t("将把当前账号的认证 Token 写入")}
                  <code className="mx-1 rounded bg-muted px-1">~/.codebuddy/settings.json</code>
                  {t("的")} <code className="mx-1 rounded bg-muted px-1">env.CODEBUDDY_AUTH_TOKEN</code>。
                  其他配置会保留；更新只影响后续加载的会话，当前运行会话不会切换。是否继续？
                </>
              ) : (
                <>
                  {codebuddyCli?.configured || codebuddyCli?.migrationRequired ? t("升级") : t("接入")}会自动写入
                  <code className="mx-1 rounded bg-muted px-1">~/.codebuddy-rotate/helper.cjs</code>
                  {t("并更新")}
                  <code className="mx-1 rounded bg-muted px-1">~/.codebuddy/settings.json</code>
                  {t("的 apiKeyHelper 配置，是否继续？")}
                </>
              )}
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setInstallConfirmOpen(false)}>
              {t("取消")}
            </Button>
            <Button onClick={() => void confirmInstallCodebuddyCli()}>{t("继续")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 删除账号确认 */}
      <Dialog open={deleteTarget !== null} onOpenChange={(o) => !o && setDeleteTarget(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("删除账号")}</DialogTitle>
            <DialogDescription>
              确定删除账号「{deleteTarget?.nickname || deleteTarget?.email || deleteTarget?.id}」？
              此操作不可撤销。
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setDeleteTarget(null)}>
              {t("取消")}
            </Button>
            <Button variant="destructive" onClick={() => void confirmDelete()}>
              {t("删除")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
