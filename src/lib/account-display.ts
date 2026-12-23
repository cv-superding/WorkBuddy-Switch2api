import { t } from "@/lib/i18n";
import type { AccountMeta, DisplayField } from "@/lib/types";

/** 显示字段偏好：note = 备注名称 / phone = 手机号 / nickname = 昵称。 */
export type { DisplayField };

/** 显示名计算所需字段（均可缺省）：本地账号记录、当前登录态、备份预览记录都能直接传入。 */
export interface DisplayableAccount {
  nickname?: string | null;
  uid?: string | null;
  id?: string | null;
  email?: string | null;
  /** 官方手机号（仅国内版账号可能有，通常脱敏）。 */
  phoneNumber?: string | null;
  /** 本地自填的完整手机号，优先于官方脱敏号。 */
  phoneNote?: string | null;
  /** 本地备注。 */
  note?: string | null;
  /** @deprecated 旧版显示字段偏好，保留兼容，不参与展示计算。 */
  displayField?: DisplayField | null;
}

/** 手机号脱敏：11 位及以上保留前 3 后 4，较短号码保留前 2 后 2；不足 7 位原样返回。 */
function maskPhone(value: string): string {
  // 官方下发的号码通常已经打过码；再次脱敏会把中间的 * 和数字混在一起改坏。
  if (value.includes("*")) return value;
  const digits = value.replace(/\D/g, "");
  if (digits.length < 7) return value;
  // 7–10 位若沿用「前 3 后 4」，遮罩为空会把号码原样展示出去。
  const head = digits.length >= 11 ? 3 : 2;
  const tail = digits.length >= 11 ? 4 : 2;
  return `${digits.slice(0, head)}${"*".repeat(digits.length - head - tail)}${digits.slice(-tail)}`;
}

/**
 * 账号显示名：备注（名称）优先，后拼手机号（自填完整号优先，官方脱敏号兜底）。
 *
 * 展示规则固定为「备注 + 手机号」，不再提供 displayField 三选一 —— 该字段保留在账号库中
 * 仅为兼容旧数据，不参与展示计算。回退链：note → email → nickname → uid → id。
 * 所有展示账号名的位置统一走本函数，保证卡片、到期查询、切换弹窗等名称一致。
 *
 * `options.maskPhone = false` only reveals the complete phone in a private, explicit context.
 */
export function displayName(account: DisplayableAccount, options?: { maskPhone?: boolean }): string {
  const rawPhone = account.phoneNote || account.phoneNumber;
  const phone = rawPhone && options?.maskPhone !== false ? maskPhone(rawPhone) : rawPhone;
  const name =
    account.note ||
    account.email ||
    account.nickname ||
    account.uid ||
    account.id ||
    t("未命名账号");
  return phone && phone !== name ? `${name} ${phone}` : name;
}

/** 账号身份行：邮箱脱敏展示（本地段只留首字符），无邮箱时回退 UID / ID。 */
export function accountIdentity(account: DisplayableAccount): string {
  if (account.email) {
    const [local, domain] = account.email.split("@");
    if (!domain) return account.email;
    return `${local.slice(0, 1)}${"*".repeat(Math.max(3, local.length - 1))}@${domain}`;
  }
  return account.uid ? `UID · ${account.uid}` : `ID · ${account.id}`;
}

/** AccountMeta 便捷转换：后端已下发全部展示字段。 */
export function metaToDisplayable(meta: AccountMeta): DisplayableAccount {
  return {
    nickname: meta.nickname,
    uid: meta.uid,
    id: meta.id,
    email: meta.email,
    phoneNumber: meta.phoneNumber,
    phoneNote: meta.phoneNote,
    note: meta.note,
    displayField: meta.displayField,
  };
}
