import { t } from "@/lib/i18n";
import { create } from "zustand";
import * as api from "@/lib/api";
import { isCreditAuthError } from "@/lib/credit-error";
import type {
  AccountMeta,
  AppStatus,
  CodeBuddyCliStatus,
  CodeBuddyCnIdeStatus,
  CreditExpiry,
} from "@/lib/types";

/** In-flight credit fetches, shared so a remount does not start a second round. */
const creditInflight = new Map<string, Promise<void>>();
const visibleCreditRefreshes = new Set<string>();
// 批量签到等异步操作可能带回旧 id。只排除已知移除的账号，允许列表外的单独查询。
const removedAccountIds = new Set<string>();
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

function errorMessage(error: unknown): string {
  try {
    return api.asError(error) || t("未知错误");
  } catch {
    // 宿主的拒绝值不一定能被 JSON.stringify 序列化，不能因此跳过 loading 清理。
    return t("未知错误");
  }
}

async function fetchCreditExpiry(id: string): Promise<CreditExpiry> {
  try {
    return await api.getCreditExpiry(id);
  } catch (e) {
    return { ok: false, error: errorMessage(e) };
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
  initialized: boolean;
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
  fetchAll: (fresh?: boolean) => Promise<void>;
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
  reconcileAccounts: (renewedIds?: string[]) => Promise<void>;
}

function invalidateCredits(state: AccountsState, ids: string[]) {
  if (!ids.length) return {};
  const creditMap = { ...state.creditMap };
  const creditLoadingMap = { ...state.creditLoadingMap };
  const creditUpdatedAtMap = { ...state.creditUpdatedAtMap };
  for (const id of ids) {
    creditInflight.delete(id);
    visibleCreditRefreshes.delete(id);
    delete creditMap[id];
    delete creditLoadingMap[id];
    delete creditUpdatedAtMap[id];
  }
  return { creditMap, creditLoadingMap, creditUpdatedAtMap, refreshingCredits: visibleCreditRefreshes.size > 0 };
}

// 同一 id 可被重新导入或授权；昵称、备注、分组等展示字段不影响积分请求。
function creditContextChanged(before: AccountMeta, after: AccountMeta) {
  return before.uid !== after.uid || (before.edition ?? "domestic") !== (after.edition ?? "domestic") ||
    before.createdAt !== after.createdAt || before.refreshedAt !== after.refreshedAt ||
    before.expiresAt !== after.expiresAt || before.refreshExpiresAt !== after.refreshExpiresAt ||
    !!before.credentialsEncrypted !== !!after.credentialsEncrypted ||
    !!before.apiRefreshRejected !== !!after.apiRefreshRejected ||
    !!before.needsRelogin !== !!after.needsRelogin || !!before.sessionRevoked !== !!after.sessionRevoked;
}

function accountSnapshot(state: AccountsState, accounts: AccountMeta[]) {
  const next = new Map(accounts.map((a) => [a.id, a]));
  for (const id of next.keys()) removedAccountIds.delete(id);
  const invalidated: string[] = [];
  for (const before of state.accounts) {
    const after = next.get(before.id);
    if (!after) removedAccountIds.add(before.id);
    if (!after || creditContextChanged(before, after)) invalidated.push(before.id);
  }
  return { accounts, initialized: true, loading: false, error: null, ...invalidateCredits(state, invalidated) };
}

export const useAccountsStore = create<AccountsState>((set, get) => ({
  accounts: [],
  initialized: false,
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

  async fetchAll(fresh = false) {
    const version = ++accountsLoadVersion;
    set({ loading: !get().initialized && get().accounts.length === 0, error: null });
    const previousStatus = get().status;
    // Client discovery can be slow; it must not delay the local account library.
    void fetchStatus().then((status) => {
      if (version === accountsLoadVersion && get().status === previousStatus) set({ status });
    }).catch(() => { /* Keep the last status when a background probe fails. */ });
    try {
      const { accounts } = await api.getAccounts(fresh);
      if (version !== accountsLoadVersion) return;
      set((state) => accountSnapshot(state, accounts));
    } catch (e) {
      if (version !== accountsLoadVersion) return;
      set({ error: errorMessage(e), loading: false });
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
    removedAccountIds.add(id);
    const state = get();
    set({
      loading: false,
      accounts: state.accounts.filter((a) => a.id !== id),
      ...invalidateCredits(state, [id]),
    });
  },

  async ensureCredits(accountIds) {
    await loadCredits(accountIds, false, false);
  },

  async refreshCredits(accountIds, opts) {
    await loadCredits(accountIds, true, opts?.silent === true);
  },

  async importLocal(edition) {
    const imported = edition ? [(await api.importLocal(edition)).account] : await api.importLocalAllEditions();
    if (!imported.length) {
      throw new Error(t("未读到本机任一版本的登录信息（国内版 / 国际版都未登录或未安装）"));
    }
    await get().reconcileAccounts(imported.map((a) => a.id));
    return imported[0];
  },

  async reconcileAccounts(renewedIds = []) {
    const version = ++accountsLoadVersion;
    try {
      // OAuth 轮询是实时读，不会自动清除授权期间缓存的账号列表。
      api.invalidateApiCache?.();
      // 本机导入或扫码已写入，元数据相同或列表回读失败时也不能复用旧积分。
      if (renewedIds.length) {
        for (const id of renewedIds) removedAccountIds.delete(id);
        set(invalidateCredits(get(), renewedIds));
      }
      const { accounts } = await api.getAccounts();
      if (version === accountsLoadVersion) set(accountSnapshot(get(), accounts));
    } catch (e) {
      if (version !== accountsLoadVersion) return;
      set({ loading: false, error: errorMessage(e) });
      throw e;
    }
  },
}));

/** 惰性刷新可能刚写入拒绝标记。每批只回读一次，不根据 401 推断吊销或重发积分请求。 */
async function syncCreditFailures(failed: Map<string, CreditExpiry>) {
  const version = accountsLoadVersion;
  const current = (s: AccountsState, a: AccountMeta) =>
    failed.has(a.id) && failed.get(a.id) === s.creditMap[a.id] && !creditInflight.has(a.id) &&
    !a.sessionRevoked && !a.needsRelogin && !a.credentialsEncrypted && !a.apiRefreshRejected;
  const state = useAccountsStore.getState();
  if (!state.accounts.some((a) => current(state, a))) return;
  const result = await api.getAccounts(true).catch(() => null);
  if (!Array.isArray(result?.accounts) || version !== accountsLoadVersion) return;
  const byId = new Map(result.accounts.map((a) => [a.id, a]));
  useAccountsStore.setState((s) => {
    let changed = false;
    const accounts = s.accounts.map((a) => {
      const next = byId.get(a.id);
      if (!next || !current(s, a) || a.uid !== next.uid ||
          (a.edition ?? "domestic") !== (next.edition ?? "domestic")) return a;
      const { sessionRevoked, needsRelogin, needsReloginReason, apiRefreshRejected } = next;
      if (!sessionRevoked && !needsRelogin && !apiRefreshRejected) return a;
      changed = true;
      return { ...a, sessionRevoked, needsRelogin, needsReloginReason, apiRefreshRejected };
    });
    return changed ? { accounts } : s;
  });
}

async function loadCredits(accountIds: string[], force: boolean, silent: boolean) {
  const ids = [...new Set(accountIds.filter((id) => id && !removedAccountIds.has(id)))];
  const state = useAccountsStore.getState();
  const needed = force ? ids : ids.filter((id) => state.creditMap[id] === undefined || creditInflight.has(id));
  if (needed.length === 0) return;

  const failed = new Map<string, CreditExpiry>();
  const requests = needed.map((id) => {
    if (force && !silent) visibleCreditRefreshes.add(id);
    const existing = creditInflight.get(id);
    if (existing) return existing;
    const pending = fetchCreditExpiry(id).then((result) => {
      if (creditInflight.get(id) !== pending) return;
      if (!result.ok && isCreditAuthError(result.error)) failed.set(id, result);
      // 先释放锁再通知订阅者，允许在收到失败结果时立即重试。
      creditInflight.delete(id);
      visibleCreditRefreshes.delete(id);
      const now = Date.now();
      useAccountsStore.setState((s) => ({
        creditMap: { ...s.creditMap, [id]: result },
        creditUpdatedAtMap: { ...s.creditUpdatedAtMap, [id]: now },
        creditLoadingMap: { ...s.creditLoadingMap, [id]: false },
        refreshingCredits: visibleCreditRefreshes.size > 0,
        lastCreditRefreshAt: now,
      }));
    });
    creditInflight.set(id, pending);
    return pending;
  });
  if (!silent) {
    useAccountsStore.setState((s) => {
      // 非 force 的补查只针对缺数据/进行中的账号：已有数据的卡片不能被切回「查询中…」。
      const loadingIds = force ? needed : needed.filter((id) => s.creditMap[id] === undefined);
      return {
        creditLoadingMap: loadingIds.length
          ? { ...s.creditLoadingMap, ...Object.fromEntries(loadingIds.map((id) => [id, true])) }
          : s.creditLoadingMap,
        refreshingCredits: visibleCreditRefreshes.size > 0,
      };
    });
  }
  await Promise.all(requests);
  if (failed.size) await syncCreditFailures(failed);
}
