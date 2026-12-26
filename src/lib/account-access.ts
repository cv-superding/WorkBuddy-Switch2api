import { t } from "./i18n";
import type { AccountMeta, AccountRefreshResult } from "./types";

export type AccountAccess = Partial<Pick<AccountMeta,
  "sessionRevoked" | "needsRelogin" | "needsReloginReason" | "credentialsEncrypted" | "apiRefreshRejected"
>>;

/** 兼容旧版诊断文案，只展示已识别的原因和业务码，避免透传网关原文。 */
function reloginMessage(account: AccountAccess) {
  const reason = typeof account.needsReloginReason === "string" ? account.needsReloginReason : "";
  const code = /\bcode\s*=\s*(\d{1,10})\b/i.exec(reason)?.[1];
  let message = t("登录已失效，请在本工具重新扫码登录");
  if (account.sessionRevoked) message = t("上游已吊销此会话，请在本工具重新扫码登录。");
  else if (/invalid_grant/i.test(reason)) message = t("上游拒绝了刷新凭据（invalid_grant），请在本工具重新扫码登录。");
  else if (/缺少 refresh token/i.test(reason)) message = t("缺少 refresh token，请在本工具重新扫码登录。");
  return code ? `${message} (code=${code})` : message;
}

/** 账号卡片、积分到期查询和刷新结果展示同一份状态，明确吊销优先于密文。 */
export function accountAccessNotice(account: AccountAccess) {
  if (account.sessionRevoked) return {
    kind: "revoked" as const,
    label: t("会话已被上游吊销"),
    message: reloginMessage(account),
  };
  if (account.needsRelogin) return {
    kind: "relogin" as const,
    label: t("需重新登录"),
    message: reloginMessage(account),
  };
  if (account.credentialsEncrypted) return {
    kind: "encrypted" as const,
    label: t("客户端密文 · 仅可切换"),
    message: t("仅保存了客户端密文，可切换桌面账号。要查询积分、签到或刷新，请在本工具扫码授权。"),
  };
  if (account.apiRefreshRejected) return {
    kind: "api" as const,
    label: t("API 需重新授权"),
    message: t("上游拒绝了 API 刷新，已停止重试。桌面快照已保留，请在本工具扫码恢复 API 授权。"),
  };
  return null;
}

export function refreshNotice(result: AccountRefreshResult) {
  const notice = accountAccessNotice(result);
  if (notice) return { level: "error" as const, title: notice.label, message: notice.message };
  if (result.refreshUpdated === true) return { level: "success" as const, title: t("Token 已刷新") };
  return {
    level: "info" as const,
    title: t("未确认 Token 更新"),
    message: t("客户端正在管理登录或服务暂时不可用时，刷新可能跳过。请勿连续重试。"),
  };
}
