import { t } from "@/lib/i18n";
import { create } from "zustand";
import * as api from "@/lib/api";
import type {
  AccountMeta,
  AppStatus,
  CodeBuddyCliStatus,
  CodeBuddyCnIdeStatus,
  CreditExpiry,
} from "@/lib/types";

/** In-flight credit fetches, shared so a remount does not start a second round. */
const creditInflight = new Map<string, Promise<void>>();
let visibleCreditRefreshes = 0;
let statusInflight: Promise<AppStatus> | undefined;
/** Only the latest full load may commit its snapshot or completion state. */
let accountsLoadVersion = 0;

function fetchStatus(): Promise<AppStatus> {
  if (!statusInflight) {
    statusInflight = api.getStatus().finally(() => {
      statusInflight = undefined;
    });
  }
  return statusInflight;
}

async function fetchCreditExpiry(id: string): Promise<CreditExpiry> {
  try {
    return await api.getCreditExpiry(id);
  } catch (e) {
    return { ok: false, error: api.asError(e) };
  }
}

/**
 * 客户端（CodeBuddy CLI / CodeBuddy IDE）状态。
 *
 * 放在 store 而不是页面局部 state：账号页每次进入都会重挂载，局部 state 被重置成
 * `null`，界面先按「未接入」渲染、等探测回来才改口。探测要读钥匙串 / Safe Storage /
 * 注册表 / 进程，慢的时候有几秒，用户就会看到「先显示未接入、过几秒改口」（上游 issue #84）。
 */
export interface ClientStatusState {
  codebuddyCli: CodeBuddyCliStatus | null;
  codebuddyCnIde: CodeBuddyCnIdeStatus | null;
}

interface AccountsState {
  accounts: AccountMeta[];
  status: AppStatus | null;
  loading: boolean;
  error: string | null;
  creditMap: Record<string, CreditExpiry>;
  creditLoadingMap: Record<string, boolean>;
  /** 账号 id -> 最近一次积分查询完成时间（成功/失败都记录） */
  creditUpdatedAtMap: Record<string, number>;
  refreshingCredits: boolean;
  lastCreditRefreshAt: number;
  /** 各客户端状态（先按上次结果渲染，后台刷新回来自然覆盖）。 */
  clientStatus: ClientStatusState;
  /** 局部更新客户端状态，避免为一路状态重设另外几路。 */
  setClientStatus: (patch: Partial<ClientStatusState>) => void;
  fetchAll: () => Promise<void>;
  refreshStatus: (signal?: AbortSignal) => Promise<void>;
  deleteAccount: (id: string) => Promise<void>;
  /** 本地就地更新账号分组（不重新拉列表，避免整页 loading）。 */
  setAccountGroupLocal: (id: string, group: string) => void;
  /** Fetch credits only for ids not already cached. */
  ensureCredits: (accountIds: string[]) => Promise<void>;
  /** Force-refresh credits. `silent` skips toolbar/card loading flicker (timer). */
  refreshCredits: (accountIds: string[], opts?: { silent?: boolean }) => Promise<void>;
  /**
   * 导入本机账号。
   * - 不传 `edition`：同时扫国内版 + 国际版，装了哪个就导哪个。
   * - 传 `edition`：只导该档位（账号页的「导入本机账号」按钮按当前标签页传）。
   */
  importLocal: (edition?: string) => Promise<AccountMeta>;
  reconcileAccounts: () => Promise<void>;
}

export const useAccountsStore = create<AccountsState>((set, get) => ({
  accounts: [],
  status: null,
  loading: false,
  error: null,
  creditMap: {},
  creditLoadingMap: {},
  creditUpdatedAtMap: {},
  refreshingCredits: false,
  lastCreditRefreshAt: 0,
  clientStatus: { codebuddyCli: null, codebuddyCnIde: null },

  setClientStatus(patch) {
    set((s) => ({ clientStatus: { ...s.clientStatus, ...patch } }));
  },


  async fetchAll() {
    const version = ++accountsLoadVersion;
    set({ loading: true, error: null });
    try {
      const [status, { accounts }] = await Promise.all([fetchStatus(), api.getAccounts()]);
      if (version !== accountsLoadVersion) return;
      set({ status, accounts, loading: false, error: null });
    } catch (e) {
      if (version !== accountsLoadVersion) return;
      set({ error: api.asError(e), loading: false });
    }
  },

  async refreshStatus(signal) {
    try {
      const status = await fetchStatus();
      if (!signal?.aborted) set({ status });
    } catch {
      // 后台探测失败时保留最后一次成功状态，下一轮轮询继续尝试。
    }
  },

  /** 就地更新某个账号的分组；不发请求、不触发整页 loading。 */
  setAccountGroupLocal(id, group) {
    accountsLoadVersion++;
    set((s) => ({
      loading: false,
      accounts: s.accounts.map((a) => (a.id === id ? { ...a, group } : a)),
    }));
  },

  async deleteAccount(id: string) {
    await api.deleteAccount(id);
    accountsLoadVersion++;
    creditInflight.delete(id);
    const { creditMap, creditLoadingMap, creditUpdatedAtMap } = get();
    const nextCredits = { ...creditMap };
    const nextLoading = { ...creditLoadingMap };
    const nextUpdatedAt = { ...creditUpdatedAtMap };
    delete nextCredits[id];
    delete nextLoading[id];
    delete nextUpdatedAt[id];
    set({
      loading: false,
      accounts: get().accounts.filter((a) => a.id !== id),
      creditMap: nextCredits,
      creditLoadingMap: nextLoading,
      creditUpdatedAtMap: nextUpdatedAt,
    });
  },

  async ensureCredits(accountIds) {
    await loadCredits(accountIds, false, false);
  },

  async refreshCredits(accountIds, opts) {
    await loadCredits(accountIds, true, opts?.silent === true);
  },

  async importLocal(edition) {
    if (edition) {
      // 只导指定档位（账号页按当前标签页传）；该版本没登录就直接报错，
      // 因为用户明确点了这一个版本的「导入本机账号」。
      const res = await api.importLocal(edition);
      await get().reconcileAccounts();
      return res.account;
    }
    // 未指定档位：同时扫国内版与国际版，装了哪个客户端就导哪个，都没登录才报错。
    const imported = await api.importLocalAllEditions();
    if (!imported.length) {
      throw new Error(t("未读到本机任一版本的登录信息（国内版 / 国际版都未登录或未安装）"));
    }
    await get().reconcileAccounts();
    return imported[0];
  },

  async reconcileAccounts() {
    const version = ++accountsLoadVersion;
    try {
      const { accounts } = await api.getAccounts();
      if (version === accountsLoadVersion) set({ accounts, loading: false, error: null });
    } catch (e) {
      if (version !== accountsLoadVersion) return;
      set({ loading: false, error: api.asError(e) });
      throw e;
    }
  },
}));

async function loadCredits(accountIds: string[], force: boolean, silent: boolean) {
  const ids = [...new Set(accountIds.filter(Boolean))];
  if (ids.length === 0) return;

  const state = useAccountsStore.getState();
  const needed = force ? ids : ids.filter((id) => state.creditMap[id] === undefined || creditInflight.has(id));
  if (needed.length === 0) return;
  if (!silent) {
    if (force) visibleCreditRefreshes++;
    useAccountsStore.setState((s) => {
      // 非 force 的补查只针对缺数据/进行中的账号：已有数据的卡片不能被切回「查询中…」。
      const loadingIds = force ? needed : needed.filter((id) => s.creditMap[id] === undefined);
      return {
        creditLoadingMap: loadingIds.length
          ? { ...s.creditLoadingMap, ...Object.fromEntries(loadingIds.map((id) => [id, true])) }
          : s.creditLoadingMap,
        refreshingCredits: visibleCreditRefreshes > 0,
      };
    });
  }
  try {
    await Promise.all(needed.map((id) => {
      const existing = creditInflight.get(id);
      if (existing) return existing;
      const pending = fetchCreditExpiry(id).then((result) => {
        if (creditInflight.get(id) !== pending) return;
        useAccountsStore.setState((s) => ({
          creditMap: { ...s.creditMap, [id]: result },
          creditUpdatedAtMap: { ...s.creditUpdatedAtMap, [id]: Date.now() },
          creditLoadingMap: { ...s.creditLoadingMap, [id]: false },
        }));
      }).finally(() => {
        if (creditInflight.get(id) === pending) creditInflight.delete(id);
      });
      creditInflight.set(id, pending);
      return pending;
    }));
  } finally {
    if (force && !silent) visibleCreditRefreshes--;
    useAccountsStore.setState({ lastCreditRefreshAt: Date.now(), refreshingCredits: visibleCreditRefreshes > 0 });
  }
}
