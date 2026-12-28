import type { AccountMeta, AppStatus } from "./types";
import { t } from "./i18n";

export type DiagnosticHost = "desktop" | "web" | "mobile" | "demo";
export type NetworkStatus = "reachable" | "unconfirmed" | "skipped";
export type CheckStatus = "ok" | "attention" | "info" | "unknown";
export const checkNames = {
  system: "运行环境",
  app: "应用版本",
  client: "WorkBuddy 客户端",
  accounts: "账号授权状态",
  store: "本地数据目录",
  domesticDb: "国内版会话数据库",
  internationalDb: "国际版会话数据库",
  githubCli: "GitHub CLI",
  githubApi: "GitHub API 连接",
} as const;
export type CheckId = keyof typeof checkNames;
export const checkIds = Object.keys(checkNames) as CheckId[];
export const statusNames = { ok: "通过", attention: "需关注", info: "提示", unknown: "未确认" } as const;

export interface Check {
  status: CheckStatus;
  detail: string;
  value?: string;
}
export type Checks = Record<CheckId, Check>;

interface Snapshot {
  status: Pick<AppStatus, "version" | "running"> | null;
  accounts: Pick<AccountMeta, "needsRelogin" | "apiRefreshRejected" | "sessionRevoked">[];
  loading: boolean;
  error: string | null;
}

// Diagnostics only ever request a public endpoint. No login, query parameters,
// report body, redirect, WebUI referrer or GitHub CLI credentials.
async function checkGitHub(signal: AbortSignal): Promise<NetworkStatus> {
  try {
    const result = await fetch("https://api.github.com/", {
      method: "HEAD", credentials: "omit", referrerPolicy: "no-referrer",
      redirect: "error", cache: "no-store", signal,
    });
    return result.ok ? "reachable" : "unconfirmed";
  } catch {
    return "unconfirmed";
  }
}

/** Both channels have a deadline. An older or hung desktop host must never
 * prevent the checks that did finish from being shown. */
export async function runDiagnostics(
  host: DiagnosticHost, includeNetwork: boolean, controller: AbortController,
  readNative: () => Promise<unknown>, snapshot: () => Snapshot,
): Promise<Checks> {
  const { signal } = controller;
  const deadline = setTimeout(() => controller.abort(), 6000);
  const expired = new Promise<null>(resolve => {
    if (signal.aborted) resolve(null);
    else signal.addEventListener("abort", () => resolve(null), { once: true });
  });
  try {
    const [native, network] = await Promise.all([
      host === "desktop" && !signal.aborted
        ? Promise.race([Promise.resolve().then(readNative).catch(() => null), expired]) : null,
      host !== "demo" && includeNetwork && !signal.aborted
        ? Promise.race([checkGitHub(signal), expired]) : "skipped" as const,
    ]);
    return evaluateChecks(host, snapshot(), native, network ?? "unconfirmed");
  } finally {
    clearTimeout(deadline);
  }
}

const ok = (detail: string, value?: string): Check => ({ status: "ok", detail, value });
const attention = (detail: string): Check => ({ status: "attention", detail });
const info = (detail: string): Check => ({ status: "info", detail });
const unknown = (detail: string): Check => ({ status: "unknown", detail });

function version(value: unknown): string | undefined {
  return typeof value === "string" && /^\d{1,5}(?:\.\d{1,5}){2}$/.test(value) ? value : undefined;
}

function systemInfo(os: unknown, release: unknown): Check {
  const numeric = typeof release === "string" && /^\d{1,6}(?:\.\d{1,5}){0,3}$/.test(release);
  if (!numeric) return unknown("无法确定操作系统版本");
  switch (os) {
    case "windows": return ok("Windows 系统版本", "Build " + release);
    case "macos": return ok("macOS 系统版本", release);
    case "linux": return ok("Linux 内核版本", release);
    default: return unknown("无法确定操作系统版本");
  }
}

function database(state: unknown): Check {
  switch (state) {
    case "found": return ok("文件存在且非空，未读取会话内容");
    case "empty": return attention("文件为空。若已使用该版本，请先检查客户端能否打开历史会话。");
    case "missing": return info("未找到文件。尚未使用该版本时无需处理。");
    case "inaccessible": return attention("无法检查文件，请确认客户端数据目录的访问权限。");
    default: return unknown("桌面检查未返回结果，请稍后重试。");
  }
}

function accountState(snapshot: Snapshot): Check {
  if (snapshot.error) return attention("读取账号列表失败，请在账号管理中重试。");
  if (snapshot.loading || !snapshot.accounts.length) return unknown("暂无账号快照，请先打开账号管理。");
  if (snapshot.accounts.some(a => a?.needsRelogin === true || a?.sessionRevoked === true)) {
    return attention("有账号需要重新登录，请前往账号管理查看。");
  }
  if (snapshot.accounts.some(a => a?.apiRefreshRejected === true)) {
    return attention("有账号的 API 刷新被拒绝，请在账号管理中检查授权。桌面切换仍可独立使用。");
  }
  if (snapshot.accounts.some(a => a?.needsRelogin !== false)) return unknown("账号状态不完整，请刷新账号列表。");
  return ok("本地快照没有重新登录提示，未请求上游验证。");
}

// Project only explicitly allowed fields into UI state. Never retain the native
// response, the store, arbitrary strings or error messages in a report.
export function evaluateChecks(
  host: DiagnosticHost, snapshot: Snapshot, native: unknown, network: NetworkStatus,
): Checks {
  const local = host === "desktop" && native && typeof native === "object"
    ? native as Record<string, unknown> : {};
  const unsupported = unknown("此项仅桌面版可检查");
  const absent = unknown("桌面检查未返回结果，请稍后重试。");
  const appVersion = version(local.version) ?? version(snapshot.status?.version);
  const checks: Checks = {
    system: host === "desktop" ? systemInfo(local.os, local.osVersion)
      : host === "web" ? info("WebUI 无法读取服务端系统版本")
      : host === "demo" ? info("演示模式，未检查本机环境") : info("移动端未检查系统版本"),
    app: appVersion ? ok("当前版本", "v" + appVersion) : unknown("未取得应用版本"),
    client: snapshot.status?.running === true ? ok("最近一次状态显示客户端正在运行")
      : snapshot.status?.running === false ? info("最近一次未检测到运行中的客户端")
      : unknown("未取得客户端状态"),
    accounts: accountState(snapshot),
    store: local.store === "found" ? ok("可访问数据目录，未测试写入")
      : local.store === "missing" ? info("尚未找到数据目录，首次使用时可能尚未创建。")
      : local.store === "inaccessible" ? attention("无法访问数据目录，请检查应用的文件访问权限。") : absent,
    domesticDb: database(local.domesticDb),
    internationalDb: database(local.internationalDb),
    githubCli: local.githubCli === "found" ? ok("可执行 gh，未检查登录和 Star 状态")
      : local.githubCli === "missing" ? info("未找到 gh。使用彗星猫前，请安装 GitHub CLI 并重启应用。") : absent,
    githubApi: network === "reachable" ? ok("当前界面可访问 GitHub 公共 API")
      : network === "unconfirmed" ? attention("无法确认连接，请检查网络、代理或浏览器限制。")
      : info("本次未请求 GitHub"),
  };
  if (host !== "desktop") {
    for (const key of ["store", "domesticDb", "internationalDb", "githubCli"] as const) checks[key] = unsupported;
  }
  if (host === "demo") {
    for (const key of checkIds) {
      if (key !== "system" && key !== "githubApi") checks[key] = unknown("演示模式未检查此项");
    }
    checks.githubApi = info("本次未请求 GitHub");
  }
  return checks;
}

// The same static messages and validated version numbers appear in the UI,
// report preview and clipboard. No JSON serialization of backend responses.
export function diagnosticReport(checks: Checks): string {
  return ["WorkBuddy Switch2api · " + t("环境诊断"), ...checkIds.map(id => {
    const check = checks[id];
    return [t(checkNames[id]), t(statusNames[check.status]), t(check.detail), check.value].filter(Boolean).join(" · ");
  })].join("\n");
}
