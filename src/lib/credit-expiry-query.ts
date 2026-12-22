import { t } from "@/lib/i18n";
import { displayName, type DisplayableAccount } from "./account-display";
import { isUnauthorizedError } from "./credit-error";
import { creditResourceName } from "./credit-package-names";
import type { CreditExpiry } from "./types";

/** 查询所需的账号最小字段；AccountMeta 可直接传入。 */
export type CreditQueryAccount = DisplayableAccount & {
  id: string;
  /** 账号仅保存了客户端加密凭据（上游「单一凭据体系」下无工具侧明文）。 */
  credentialsEncrypted?: boolean;
  /** 客户端登录态已失效，需重新登录。 */
  needsRelogin?: boolean;
};

export interface ExpiringCreditPackage {
  key: string;
  name: string;
  remaining: number;
  total: number;
  expireAt: number;
  expired: boolean;
  expiringSoon: boolean;
}

export interface AccountExpiringCredits {
  accountId: string;
  accountName: string;
  /** 截止日前（含当天）到期的积分包剩余量之和。 */
  total: number;
  packages: ExpiringCreditPackage[];
  status: "ok" | "loading" | "error" | "missing" | "unlimited";
  message?: string;
  updatedAt?: number;
}

/** `YYYY-MM-DD` → 当天本地时间 23:59:59.999；非法日期返回 null。 */
export function cutoffEndOfDay(value: string): number | null {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const date = new Date(year, month - 1, day, 23, 59, 59, 999);
  if (
    date.getFullYear() !== year ||
    date.getMonth() !== month - 1 ||
    date.getDate() !== day
  ) {
    return null;
  }
  return date.getTime();
}

/** Date → 本地日期的 `YYYY-MM-DD`，供 `<input type="date">` 使用。 */
export function toDateInputValue(date: Date): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** 当前月份的最后一天（本地日期），到期查询的默认截止日。 */
export function currentMonthEndDateInputValue(now: Date = new Date()): string {
  return toDateInputValue(new Date(now.getFullYear(), now.getMonth() + 1, 0));
}

/**
 * 按账号统计截止日前（含当天）到期、且仍有余额的积分包。
 *
 * - `expireAt == null` 表示长期有效，不计入；
 * - 已过期（`expired`）但仍有余额的包也计入，因为用户口径是「截止日前累计到期」；
 * - 企业版不限量/查询失败/未采集的账号保留一行状态说明，避免静默漏掉账号。
 */
export function queryExpiringCredits(
  accounts: readonly CreditQueryAccount[],
  creditMap: Readonly<Record<string, CreditExpiry>>,
  cutoffMs: number,
  creditLoadingMap: Readonly<Record<string, boolean>> = {},
): AccountExpiringCredits[] {
  const rows = accounts.map((account): AccountExpiringCredits => {
    const id = account.id;
    const credit = creditMap[id];
    const base: AccountExpiringCredits = {
      accountId: id,
      accountName: displayName(account),
      total: 0,
      packages: [],
      status: "missing",
      message: t("尚未采集积分，点「刷新积分」后再查"),
      updatedAt: credit?.updatedAt,
    };

    if (creditLoadingMap[id]) {
      return { ...base, status: "loading", message: t("正在查询积分…") };
    }
    if (account.credentialsEncrypted) {
      return {
        ...base,
        status: "error",
        message: account.needsRelogin
          ? t("登录已失效，请在本工具重新扫码登录")
          : t("该账号仅保存客户端密文，无法查询积分；请在工具内扫码登录重新授权"),
      };
    }
    if (!credit) return base;
    if (!credit.ok) {
      return {
        ...base,
        status: "error",
        message: isUnauthorizedError(credit.error)
          ? account.needsRelogin
            ? t("登录已失效，请在本工具重新扫码登录")
            : t("凭据已失效，请在本工具重新扫码登录")
          : credit.error || t("积分查询失败"),
      };
    }
    if (credit.unlimited) {
      return {
        ...base,
        status: "unlimited",
        message: t("企业版不限量，不列入到期积分统计"),
      };
    }

    const packages = (credit.resources ?? [])
      .filter(
        (resource) =>
          resource.remaining > 0 &&
          resource.expireAt != null &&
          resource.expireAt <= cutoffMs,
      )
      .map((resource, index) => ({
        key: `${resource.packageCode ?? resource.packageName ?? "resource"}-${resource.expireAt}-${index}`,
        name: creditResourceName(resource, t("未命名资源包")),
        remaining: resource.remaining,
        total: resource.total,
        expireAt: resource.expireAt as number,
        expired: resource.expired,
        expiringSoon: resource.expiringSoon,
      }))
      .sort((left, right) => left.expireAt - right.expireAt || right.remaining - left.remaining);

    const total = packages.reduce((sum, item) => sum + item.remaining, 0);
    return {
      ...base,
      status: "ok",
      total,
      packages,
      message: packages.length === 0 ? t("截止日前没有到期积分") : undefined,
    };
  });

  // 排序规则：查询失败/未采集/无效的账号一律排最后（status 权重），
  // 同组内按积分降序，积分相同按账号名（中文拼音序）。
  // 不能只靠 total 降序 —— 失败账号可能残留历史积分，成功账号也可能为 0，
  // 那样会把失败账号混进成功列表里。
  const rank = (row: AccountExpiringCredits): number => {
    switch (row.status) {
      case "ok":
        return 0;
      case "loading":
        return 1;
      case "missing":
        return 2;
      case "error":
      default:
        return 3;
    }
  };
  return rows.sort(
    (left, right) =>
      rank(left) - rank(right) ||
      right.total - left.total ||
      left.accountName.localeCompare(right.accountName, "zh-CN"),
  );
}

/** 与账号卡片一致的积分格式，避免 0.1 这类小数被四舍五入。 */
export function formatCreditAmount(value: number): string {
  if (!Number.isFinite(value)) return "—";
  return new Intl.NumberFormat("zh-CN", { maximumFractionDigits: 2 }).format(value);
}

/** 积分包到期时刻（精确到分钟）。 */
export function formatExpiryDateTime(timestamp: number): string {
  const date = new Date(timestamp);
  if (Number.isNaN(date.getTime())) return "—";
  return date.toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}
