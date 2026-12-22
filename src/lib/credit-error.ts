import { t } from "@/lib/i18n";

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

/** 是否鉴权类失败（401/403/unauthorized）：用于把账号状态提示成「需要重新登录」而不是原始网关错误。 */
export function isUnauthorizedError(message?: string | null): boolean {
  if (!message) return false;
  return /(^|\D)(401|403)(\D|$)|unauthorized|authorization required/i.test(message);
}
