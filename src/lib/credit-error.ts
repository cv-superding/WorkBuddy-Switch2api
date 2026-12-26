import { t } from "@/lib/i18n";
import { accountAccessNotice, type AccountAccess } from "./account-access";

/** Avoid exposing raw reqwest transport errors and gateway HTML in account cards. */
export function cleanCreditErrorMessage(message: string | null | undefined): string {
  const text = (message ?? "").trim();
  if (!text) return t("积分查询失败");

  if (
    /error sending request for url\s*\(/i.test(text) ||
    /^(?:error trying to connect|failed to connect|dns error|connection (?:refused|reset|aborted)|request timed out|operation timed out)\b/i.test(text)
  ) {
    return t("连接上游服务失败，请检查网络或代理设置后重试。");
  }

  if (!/^<(!doctype|html|head)/i.test(text)) return text;
  const title = /<title>([^<]*)<\/title>/i.exec(text)?.[1]?.trim();
  return title ? t("服务端拒绝了请求：{p0}", { p0: title }) : t("服务端返回了无法解析的错误响应");
}

/** 积分被拒不等于整个登录态失效。仅账号信息已确认需要重登时才建议扫码。 */
export function creditFailureMessage(message?: string | null, account: AccountAccess = {}): string {
  const notice = accountAccessNotice(account);
  if (notice && (account.credentialsEncrypted || isCreditAuthError(message))) return notice.message;
  if (!isUnauthorizedError(message)) return cleanCreditErrorMessage(message);
  return /(^|\D)403(\D|$)/.test(message ?? "")
    ? t("积分查询被拒绝（HTTP 403），请核对账号权限。")
    : t("积分查询未通过认证（HTTP 401），请稍后重试。");
}

/** 积分接口有时只保留上游错误文本。是否需要重新授权仍由账号库判断。 */
export function isCreditAuthError(message?: string | null): boolean {
  return isUnauthorizedError(message) || /invalid_grant|refresh token revoked|已吊销/i.test(message ?? "");
}

/** 判断查询是否被拒绝，不据此修改账号状态。 */
export function isUnauthorizedError(message?: string | null): boolean {
  if (!message) return false;
  return /(^|\D)(401|403)(\D|$)|unauthorized|authorization required/i.test(message);
}
