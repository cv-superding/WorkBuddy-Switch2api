import { t } from "./i18n";
import type { ModelBudgetRule, ModelBudgetSnapshot } from "./model-budgets";
// 与 Rust 后端命令返回结构对齐的类型定义（对照 server.py 各 API 响应）

/** 本地显示字段偏好：note=备注名称 / phone=手机号 / nickname=昵称。 */
export type DisplayField = "note" | "phone" | "nickname";

export interface AccountMeta {
  id: string;
  uid: string | null;
  email: string | null;
  nickname: string | null;
  /** 官方手机号（实时读 profile_raw，仅国内版账号可能有，且通常是脱敏号）。 */
  phoneNumber?: string | null;
  /** 本地自填手机号（完整号码，仅保存在本机，复制时优先使用）。 */
  phoneNote?: string | null;
  /** 本地备注（用户自填，不来自官方数据）。 */
  note?: string | null;
  /** 本地显示字段偏好。 */
  displayField?: DisplayField | null;
  enterpriseName: string | null;
  expiresAt: number | null;
  refreshExpiresAt: number | null;
  refreshedAt: number | null;
  createdAt: number | null;
  /** 上次被设为「当前账号」的时间（仅记录经由本工具发起的切换）。 */
  lastSwitchedAt?: number | null;
  needsRelogin: boolean;
  needsReloginReason: string | null;
  /** 上游已明确吊销会话（12153 refresh token revoked），不是本地自然过期。 */
  sessionRevoked?: boolean;
  /** API 刷新凭据已被拒绝，桌面快照仍独立保留。 */
  apiRefreshRejected?: boolean;
  /** 凭据为加密信封（只能切换客户端）—— 中性能力边界，不是故障。 */
  credentialsEncrypted?: boolean;
  /** 账号分组："desktop"=桌面端 / "proxy"=反代API / 缺失=未分组 */
  group?: string | null;
  /** 客户端版本："domestic"=国内版（缺失时视为国内版）/ "international"=国际版 */
  edition?: string | null;
}

export type AccountRefreshResult = AccountMeta & {
  /** 旧版宿主没有此字段，不能按成功处理。 */
  refreshUpdated?: boolean;
};

/** 客户端版本的展示文案与进程名。 */
export const EDITIONS = [
  { value: "domestic", label: "国内版", processName: "WorkBuddy" },
  { value: "international", label: "国际版", processName: "WorkBuddyAI" },
] as const;

export function editionLabel(edition?: string | null): string {
  return edition === "international" ? t("国际版") : t("国内版");
}

/** 是否国际版（国内版是默认值，字段缺失也算国内版）。 */
export function isInternational(acc: { edition?: string | null }): boolean {
  return acc.edition === "international";
}

/** GET /api/editions —— 两个版本的客户端状态。 */
export interface EditionStatus {
  key: string;
  label: string;
  processName: string;
  authFile: string;
  authFileExists: boolean;
  installed: boolean;
  running: boolean;
  currentUid: string | null;
  snapshotExists: boolean;
}

/** 账号分组的合法取值与展示文案。 */
export const ACCOUNT_GROUPS = [
  { value: "", label: "未分组" },
  { value: "desktop", label: "桌面端" },
  { value: "proxy", label: "反代API" },
] as const;

export function accountGroupLabel(group?: string | null): string {
  if (group === "desktop") return t("桌面端");
  if (group === "proxy") return t("反代API");
  return t("未分组");
}

/** 鉴权文件里的「当前账号」展示字段（加密信封已被后端收敛成字符串或 null）。 */
export interface CurrentAccount {
  uid: string | null;
  nickname: string | null;
  email: string | null;
}

export interface AppStatus {
  running: boolean;
  authFile: string;
  /** 国内版那份鉴权文件（`workbuddy-desktop.info`）里的当前账号。 */
  current: CurrentAccount | null;
  /** 国际版那份鉴权文件（`workbuddy-desktop-ai.info`）里的当前账号。 */
  currentInternational: CurrentAccount | null;
  appPath: string;
  version: string;
  rateLimits?: RateLimitEntry[];
}

export interface RateLimitEntry {
  model: string;
  resetAt: number;
  /** 明确产生该提示的账号；旧日志可能没有这个字段。 */
  uid?: string | null;
  /** 明确产生该提示的客户端版本；旧日志可能没有这个字段。 */
  edition?: "domestic" | "international" | string | null;
  /** 只有 uid 与合法 edition 同时存在时才为 true。 */
  confirmed?: boolean;
}

export interface FreeQuotaItem {
  model: string;
  status: "normal" | "exhausted" | "pending_auth" | "authorized" | string;
  percent: number | null;
  resetAt: number;
  sharedModels?: string[];
}

export interface FreeQuotaAccount {
  uid: string;
  edition: "domestic" | "international" | string;
  name: string;
  note: string;
  quotas: FreeQuotaItem[];
}

export interface FreeQuotaReport {
  updatedAt: number;
  accounts: FreeQuotaAccount[];
}

export interface OAuthStartResult {
  loginId: string;
  verificationUri: string;
  expiresIn: number;
  /** 本次登录使用的档位：`domestic` / `international`。 */
  edition?: string;
}

export interface OAuthPollResult {
  done: boolean;
  result?: AccountMeta;
  error?: string;
}

/** 导出文件中的完整账号记录（含 token，仅导出命令返回；字段与账号库原始记录一致）。 */
export interface AccountRecord {
  id?: string;
  uid?: string | null;
  nickname?: string | null;
  email?: string | null;
  access_token?: string | null;
  refresh_token?: string | null;
  token_type?: string | null;
  domain?: string | null;
  expiresAt?: number | null;
  refreshExpiresAt?: number | null;
  auth_raw?: unknown;
  profile_raw?: unknown;
  createdAt?: number | null;
  [key: string]: unknown;
}

/** 导入文件账号的脱敏预览（不含 token）。 */
export interface ImportPreviewAccount {
  index: number;
  uid: string | null;
  nickname: string | null;
  email: string | null;
  hasToken: boolean;
  /**
   * 凭据是 WorkBuddy 5.6 的加密信封：**可以导入**（切换账号只需原样写回），
   * 但刷新 token / 签到 / 积分查询这些需要明文 token 的功能用不了。
   */
  encrypted?: boolean;
}

/** 导入结果计数。 */
export interface ImportResult {
  ok: boolean;
  imported: number;
  skipped: number;
  overwritten: number;
  /** 其中凭据是加密信封的数量（只能用于切换账号）。 */
  encrypted: number;
}

export interface Session {
  id: string;
  title: string;
  cwd: string;
  updatedAt: number;
  hasHistory: boolean;
  /** WorkBuddy playground（侧栏「任务」）；缺省视为空间会话。 */
  isPlayground?: boolean;
}

/** 账号间复制会话时，附属数据（工具输出 / 产物索引 / 任务 / 文件历史）的搬运统计。 */
export interface CopySideStat {
  sideFiles: number;
  sideBytes: number;
  /** 正文里引用到的附件（SHA256）个数。 */
  blobsReferenced: number;
  /** 引用了、但本地附件仓库里找不到的个数（正常应为 0）。 */
  blobsMissing: number;
  /** 源会话有工作区快照但没搬（体积可达数百 MB）。 */
  snapshotNotCopied: boolean;
  errors: string[];
}

export interface CopyResult {
  id: string;
  newId: string;
  jsonlCopied: boolean;
  /** 附属数据搬运统计（更早的版本没有这个字段）。 */
  side?: CopySideStat;
  mappingWritten: boolean;
  backup: string;
}

export interface SwitchResult {
  ok: boolean;
  account: string;
  backup: string | null;
  /** 路径 C：把 user_id 置空，让所有账号共享同一份会话。不产生副本。 */
  sessionShare?: {
    total: number;
    shared: number;
    skippedClaw: number;
    /** 归属被改写到目标账号的分组数（新版 spaces 按账号隔离，切号后需跟着走） */
    spacesReassigned?: number;
    /** 显示名映射的补齐结果：本次新增几条、合计几条 */
    displayNames?: { added: number; total: number; error?: string };
    error?: string;
  };
  sessionCopy?: {
    sourceUid: string;
    targetUid: string;
    copied: CopyResult[];
    errors?: { id: string; error: string }[];
  };
}

export interface CheckinConfig {
  enabled: boolean;
  /** Legacy persisted fields; accepted by the backend but ignored by scheduling. */
  start_hour?: number;
  end_hour?: number;
  keepalive_days: number;
  lazy_refresh_hours: number;
  /** 不自动签到的账号 id 列表（勾选后自动周期与批量签到跳过它们；手动签到不受影响）。 */
  excluded_account_ids?: string[];
}

/** 受限 API Key：可限定可用模型（留空 = 不限），主 key 仍全权限。 */
export interface ProxyApiKey {
  key: string;
  /** 备注，仅用于界面辨认。 */
  note: string;
  /** 允许的模型，支持 `*` 通配（`deepseek*` / `*flash`）；空数组 = 不限制。 */
  models: string[];
}

/** OpenAI 兼容反代的配置。 */
/** 一个版本的接入点：开关、监听地址、API Key、账号名单**全部独立**。 */
export interface ModelRouting {
  mode: "cloud" | "local" | "smart";
  free_only: boolean;
  ollama: boolean;
  lmstudio: boolean;
  local_model: string;
}

export interface ProxyEndpoint {
  model_budgets?: ModelBudgetRule[];
  model_routing?: ModelRouting;
  /** Desktop-only change detector for model imports. */
  importRevision?: string;
  enabled: boolean;
  /** `host:port`。 */
  listen: string;
  /** 留空 = 不鉴权（只在监听 127.0.0.1 时才建议留空）。 */
  api_key: string;
  /** 额外 API Key（每把可限定模型）；主 key 为空但这里非空也照样要求鉴权。 */
  api_keys?: ProxyApiKey[];
  /** 参与**这个入口**反代的 uid；留空 = 该版本的全部账号。 */
  accounts: string[];
  /**
   * **额外放行**的模型：上游列表里没有、但本入口实测可用的。
   *
   * 上游的模型列表是给客户端 UI 看的展示列表，**不等于可用模型全集**
   * （例：`deepseek-v4.1-flash` 在国际版上游能用，却没出现在国际版列表里）。
   * 填进来的模型会并入本入口 `GET /v1/models`，并**跳过版本校验**。
   */
  extra_models: string[];
  /**
   * 客户端模型别名：`客户端写的名字 → 上游真实模型 ID`。
   * 请求进来会先改名再走版本防火墙 / 选号 / 出站；别名也会列进 `/v1/models`（带 `alias_of`）。
   * 老配置里没有这个字段，后端按空 map 处理。
   */
  aliases?: Record<string, string>;
  /** 积分保护阈值：账号剩余积分 ≤ 该值时不派发（0 = 关闭）。余额取本地观察快照。 */
  min_credits?: number;
  /**
   * 临期积分优先：打开后，首次分配的轮转顺序改为「最先到期的桶 → 桶内临期总量降序」。
   * 只改轮转兜底，不动会话粘性、健康过滤与积分保护；快照缺失/过期时回退匀速轮转。
   */
  expiry_priority?: ProxyExpiryPriorityConfig;
}

export const DEFAULT_EXPIRY_THRESHOLD = 50;
export const EXPIRY_SNAPSHOT_TTL_MS = 5 * 60 * 1000;

/** 临期积分优先配置（随反代入口一起保存）。 */
export interface ProxyExpiryPriorityConfig {
  /** 是否开启临期优先。默认 false。 */
  enabled: boolean;
  /** 截止日 `YYYY-MM-DD`（按 Asia/Shanghai 自然日结束时刻计）。 */
  deadline: string;
  /** 只计入剩余积分严格大于该值的单个资源包（默认 50，0 表示计入所有正余额）。 */
  low_credit_threshold?: number;
}

/** 一个临期积分资源包（仅用于临期榜展示）。 */
export interface ExpiryPriorityPackage {
  name: string;
  remaining: number;
  expire_at: number;
}

/** 某个账号的临期摘要：按到期日（Asia/Shanghai 自然日）分桶，桶内再按总量排序。 */
export interface ExpiryPriorityBucket {
  /** 该桶对应的自然日 0 点（毫秒时间戳）。 */
  day: number;
  /** 该桶内最早到期的时刻（毫秒时间戳）。 */
  earliest_expire_at: number;
  /** 该桶内临期资源包的剩余总量。 */
  total: number;
  packages: ExpiryPriorityPackage[];
}

/** 临期榜里的一行账号。 */
export interface ExpiryPriorityAccountRank {
  account_id: string;
  account_name?: string;
  buckets: ExpiryPriorityBucket[];
  total_expiring: number;
  earliest_expire_at: number | null;
}

/** 临期积分扫描结果（同时作为排行榜数据）。 */
export interface ExpiryPriorityScanResult {
  ok: boolean;
  /** 扫描完成时刻（毫秒时间戳）。 */
  scanned_at: number;
  deadline: string;
  /** 快照键：`版本:截止日`。快照还须匹配已保存的名单和阈值。 */
  key: string;
  selected_uids: string[];
  low_credit_threshold: number;
  accounts: ExpiryPriorityAccountRank[];
}

/** 正在使用中的「账号 × 模型」对（最近窗口内成功请求过）。 */
export interface ExpiryPriorityActiveModel {
  uid: string;
  model: string;
  /** 最近一次成功请求的时间戳（毫秒）。 */
  ts: number;
}

/** 账号的模型冻结状态（内存态，重启清零）。 */
export interface ExpiryPriorityFrozenModel {
  model: string;
  remainingMs: number;
  /** 预计恢复时刻（毫秒时间戳）。 */
  resumeAtMs: number;
}

/** 只读预览：反代页参与轮转账号池显示「账号 · 在用模型」「冻结 · 恢复时间」「下一个优选」。 */
export interface ExpiryPriorityPreview {
  ok: boolean;
  edition: string;
  enabled: boolean;
  deadline: string;
  selected_uids: string[];
  low_credit_threshold: number;
  /** 最近在用的账号 uid（= active[0].uid，兼容旧字段）。 */
  current_uid: string | null;
  /** 临期优先快照有效时，排除所有在用账号后的下一个优选 uid。 */
  next_uid: string | null;
  order: string[];
  /** 「在用」判定窗口（毫秒）。 */
  active_window_ms?: number;
  /** 最近窗口内成功请求过的「账号 × 模型」，按最近时间倒序。 */
  active?: ExpiryPriorityActiveModel[];
  /** uid -> 被冻结的模型及恢复时间。 */
  frozen?: Record<string, ExpiryPriorityFrozenModel[]>;
}

/** 反代配置：国内版与国际版各一个独立入口，互不影响。 */
export interface ProxyConfig {
  /** 国内版入口（`.workbuddy` / www.codebuddy.cn）。 */
  domestic: ProxyEndpoint;
  /** 国际版入口（`.workbuddy-ai` / www.workbuddy.ai）。 */
  international: ProxyEndpoint;
  /**
   * 反代**出网**代理（反代请求上游时走它），形如 `http://127.0.0.1:7897`。
   *
   * 留空 = 直连，并且会显式关掉「跟随系统环境变量代理」。
   * 字段名与后端 serde 保持一致（snake_case），否则保存时会被丢掉。
   */
  upstream_proxy?: string | null;
}

/** 某一个入口的运行状态。 */
export interface ProxyEndpointStatus {
  /** "domestic" | "international" */
  edition: string;
  label: string;
  enabled: boolean;
  listen: string;
  hasApiKey: boolean;
  /** 该入口的账号数（0 = 该版本的全部账号都参与）。 */
  accountCount: number;
  /** 是否正在监听该端口。 */
  running: boolean;
}

export interface ProxyStatus {
  /** 有没有**任何**入口在监听。 */
  running: boolean;
  endpoints: ProxyEndpointStatus[];
}

/** 「获取模型ID」的结果：客户端 model 字段该填什么。 */
/** 一档（国内版 / 国际版）的模型列表。两版的模型不一样，所以分开看。 */
export interface ProxyModelMeta {
  local?: boolean;
  virtual?: boolean;
  id?: string;
  name?: string;
  alias_of?: string;
  /** 上游 /v3/config 的权威计费字段，例如 "x0.00" / "x0.03"。 */
  credits?: string;
  /** 按官方折扣系数估算的展示倍率（如 "x0.40"），仅供展示、非实际扣费价；无数值折扣时与 credits 相同。 */
  effective_credits?: string;
  /** 存在官方数值折扣、可给出估算倍率时为 "official"；纯文案活动不设此值。 */
  effective_source?: "official";
  /** 当前生效促销的官方徽标与文案（仅供悬停说明，不参与折算）。 */
  promotion_label?: string;
  promotion_hint?: string;
  /** 当前生效促销是否自带数值折扣；false 表示只有文案、无法估算，实际扣费以官方为准。 */
  promotion_numeric?: boolean;
  /** credits == "x0.00" 时为 true；仅作展示标记，不影响转发与计费。 */
  free?: boolean;
  context_length?: number;
  max_output_tokens?: number;
  supports_images?: boolean;
  supports_tool_call?: boolean;
  supports_reasoning?: boolean;
}

export interface ProxyModelsEdition {
  /** "domestic" | "international" */
  edition: string;
  label: string;
  models: string[];
  /** 模型能力/计费元数据（可选，老后端不返回时按空处理）。 */
  modelsMeta?: Record<string, ProxyModelMeta>;
  source: string;
  sourceUrl: string;
  /** 这一档没拉到时的原因；拉到则为 null。 */
  error: string | null;
}

export interface ProxyModels {
  /** 分档明细（拉的是哪一档就有几条）。 */
  editions: ProxyModelsEdition[];
  /** 扁平并集，兼容旧用法。 */
  models: string[];
  source: string;
  sourceUrl: string;
}

export interface UsageBucket {
  requests?: number;
  errors?: number;
  promptTokens?: number;
  completionTokens?: number;
  credit?: number;
  nickname?: string;
}

/** 反代累计用量：总计 + 按账号 + 按模型 + 最近请求。 */
export interface ProxyUsage {
  modelBudgets?: ModelBudgetSnapshot;
  updatedAt?: number;
  total: UsageBucket;
  byAccount: Record<string, UsageBucket>;
  byModel: Record<string, UsageBucket>;
  recent: Array<{
    ts: number;
    uid: string;
    nickname?: string;
    model: string;
    stream: boolean;
    ok: boolean;
    promptTokens: number;
    completionTokens: number;
    credit?: number;
  }>;
}

export interface CheckinLog {
  ts: number;
  accountId: string | null;
  email: string;
  result: string;
  error?: string;
}

export interface CheckinResult {
  result: string;
  error?: string;
}

export interface TravelConfig {
  enabled: boolean;
}

export type TravelStatusLabel = "untraveled" | "no-buddy" | "traveling" | "finished";

export interface TravelStatus {
  label: TravelStatusLabel;
  rewardCredit: number | null;
  locationName?: string | null;
  arriveAt?: number | null;
  /**
   * 该账号所在档位是否支持成长中心。
   * 国际版为 `false`（后端返回，前端据此隐藏旅行标签）。
   */
  supported?: boolean;
}

export interface AutoRotateConfig {
  enabled: boolean;
  check_interval_minutes: number;
  cooldown_minutes: number;
  min_gap_hours: number;
  min_urgency_hours: number;
  active_guard_minutes: number;
  min_remaining_credits: number;
}

export interface RotateLog {
  ts: number;
  action: string;
  reason?: string | null;
  from?: { id: string; name?: string | null } | null;
  to?: { id: string; name?: string | null } | null;
}

export interface RotateStatus {
  config: AutoRotateConfig;
  cliConfigured: boolean;
  activeAccountId: string | null;
  activeAccountName: string | null;
  lastCheckAt: number | null;
  lastSwitchAt: number | null;
}

export interface CreditResource {
  packageCode: string | null;
  packageName: string | null;
  total: number;
  remaining: number;
  used: number;
  status: number | null;
  expireAt: number | null;
  expired: boolean;
  expiringSoon: boolean;
}

export interface CreditExpiry {
  ok: boolean;
  accountId?: string | null;
  accountName?: string;
  updatedAt?: number;
  totalCapacity?: number;
  totalRemaining?: number;
  expiringSoonRemaining?: number;
  expiredRemaining?: number;
  soonestExpireAt?: number | null;
  expiringSoon?: boolean;
  expired?: boolean;
  /** 企业配额：limitNum = -1 表示不限量（数字字段为 null，resources 为空）。 */
  unlimited?: boolean;
  resources?: CreditResource[];
  error?: string;
}

export interface CreditStatsSummary {
  currentRemaining: number;
  currentCapacity: number;
  usageToday: number;
  usage7Days: number;
  usageThisMonth: number;
  todayCheckedInAccounts: number;
  todaySuccess: number;
  todayAlready: number;
  todayFailed: number;
}

export interface CreditStatsDailyPoint {
  date: string;
  usage: number;
  /** 官方用量按模型聚合（全量，不受请求明细条数限制）；本地观察口径下为空 */
  models?: { model: string; requestCount: number; credit: number }[];
}

export interface CreditStatsAccount {
  accountId: string;
  accountName: string;
  isCurrent: boolean;
  currentRemaining: number | null;
  totalCapacity: number | null;
  lastSnapshotAt: number | null;
  usageToday: number;
  usage7Days: number;
  usageThisMonth: number;
  checkedInToday: boolean | null;
  checkinStatusToday: string | null;
  lastCheckinAt: number | null;
  lastCheckinResult: string | null;
  /** 按账号的逐日观察消耗（缺省兼容旧后端）；官方可用时趋势图优先使用官方 daily */
  daily?: CreditStatsDailyPoint[];
}

export interface CreditStatsUsageEvent {
  kind: "usage";
  ts: number;
  date: string;
  accountId: string;
  accountName: string;
  amount: number;
}

export interface CreditStatsCheckinEvent {
  kind: "checkin";
  ts: number;
  date: string;
  accountId: string | null;
  accountName: string;
  result: string;
  error?: string | null;
}

export type CreditStatsEvent = CreditStatsUsageEvent | CreditStatsCheckinEvent;

export type CreditOfficialUsageStatus = "complete" | "partial" | "unavailable";

export interface CreditOfficialUsageSummary {
  usageToday: number;
  usage7Days: number;
  usageThisMonth: number;
}

export interface CreditOfficialUsageModel {
  model: string;
  requestCount: number;
  credit: number;
}

export interface CreditOfficialUsageAccount {
  accountId: string;
  accountName: string;
  ok: boolean;
  requestCount: number;
  detailTruncated: boolean;
  usageToday: number | null;
  usage7Days: number | null;
  usageThisMonth: number | null;
  error?: string | null;
  reportedTotal?: number | null;
  fetchedCount?: number;
  /** 缺省兼容旧后端响应。 */
  models?: CreditOfficialUsageModel[];
  /** 按账号的逐日官方消耗（全量聚合，不受 requests 明细上限影响；缺省兼容旧后端） */
  daily?: CreditStatsDailyPoint[];
}

export interface CreditOfficialUsageRequest {
  accountId: string;
  accountName: string;
  requestId: string;
  credit: number;
  model: string;
  client: string;
  requestTime: string;
}

export interface CreditOfficialUsageError {
  accountId: string;
  accountName: string;
  error: string;
}

export interface CreditOfficialUsage {
  status: CreditOfficialUsageStatus;
  rangeStart: string;
  rangeEnd: string;
  /** 官方用量最近一次采集时间；缓存命中时保持采集当时的时间。 */
  collectedAt?: number;
  summary: CreditOfficialUsageSummary;
  daily: CreditStatsDailyPoint[];
  accounts: CreditOfficialUsageAccount[];
  requests: CreditOfficialUsageRequest[];
  /** 官方全部有效请求按模型汇总；不受 requests 明细上限影响。 */
  models?: CreditOfficialUsageModel[];
  detailLimitPerAccount: number;
  errors: CreditOfficialUsageError[];
}

interface StatisticsTime {
  generatedAt: number;
  generatedDate?: string;
  utcOffsetMinutes?: number;
}

export interface CreditStatistics extends StatisticsTime {
  retentionDays: number;
  coverageStartAt: number | null;
  summary: CreditStatsSummary;
  daily: CreditStatsDailyPoint[];
  accounts: CreditStatsAccount[];
  events: CreditStatsEvent[];
  /** 官方接口不可用时仍使用上述本地观察字段；缺省兼容旧后端。 */
  officialUsage?: CreditOfficialUsage;
}

export interface TokenStatsTotals { total: number; input: number; output: number; cacheRead: number; cacheWrite: number; uncachedInput: number; records: number; cacheHitRate: number | null; }
export interface TokenStatsGroup extends TokenStatsTotals { key: string; title?: string | null; project?: string; sessionId?: string; }
export interface TokenStatsSource { source: "workbuddy" | "workbuddy-ai" | "codebuddy-cli" | "codebuddy-ide"; summary: TokenStatsTotals; models: TokenStatsGroup[]; projects: TokenStatsGroup[]; sessions: TokenStatsGroup[]; daily: TokenStatsGroup[]; /** Optional model-specific daily series for trend filtering. */ dailyByModel?: Record<string, TokenStatsGroup[]>; hours: TokenStatsGroup[]; filesScanned: number; parseErrors: number; coverageStartAt?: number | null; coverageEndAt?: number | null; }
export interface TokenStatistics extends StatisticsTime { rangeDays?: number | null; sources: TokenStatsSource[]; }

export interface CodeBuddyCliStatus {
  configured: boolean;
  authMode?: "settings-env" | "api-key-helper";
  environmentOverride?: boolean;
  settingsPresent: boolean;
  helperPresent: boolean;
  helperSupportsAccountIds: boolean;
  helperCurrent?: boolean;
  migrationRequired?: boolean;
  syncPending?: boolean;
  /**
   * 保活刷新刚写完账号库、settings 尚未跟上的正常中间态：稍候会自动完成，
   * 不该提示用户「认证脱节」（否则每次启动都要弹一次）。
   */
  syncInProgress?: boolean;
  activeIndex: number | null;
  activeAccountId: string | null;
  activeAccountName: string | null;
  accountCount: number;
  statePath: string;
}

export interface CodeBuddyCliSwitchResult {
  ok: boolean;
  configured: boolean;
  synced: boolean;
  verified?: boolean;
  authMode?: "settings-env" | "api-key-helper";
  activeIndex?: number;
  activeAccountId?: string;
  source?: string;
  skipped?: boolean;
  message?: string;
  error?: string;
}

export interface CodeBuddyCliInstallResult {
  ok: boolean;
  configured: boolean;
  helperPresent: boolean;
  helperSupportsAccountIds: boolean;
  verified?: boolean;
  authMode?: "settings-env" | "api-key-helper";
  message?: string;
  error?: string;
}

export interface GithubConfig {
  owner?: string;
  repo?: string;
  proxy?: string;
}

export interface UpdateInfo {
  ok: boolean;
  current?: string;
  latest?: string;
  latestTag?: string;
  hasUpdate?: boolean;
  releaseName?: string;
  notes?: string;
  releaseUrl?: string;
  publishedAt?: string;
  error?: string;
  message?: string;
}

/** CodeBuddy CN IDE（桌面客户端）状态；与 CodeBuddy CLI 独立。 */
export interface CodeBuddyCnIdeStatus {
  installed: boolean;
  running: boolean;
  dataDir: string | null;
  dbPath: string | null;
  dbExists: boolean;
  appPath: string | null;
  activeAccountId: string | null;
  activeAccountName: string | null;
  detectedFrom?: string;
  statePath?: string;
}

export interface CodeBuddyCnIdeSwitchResult {
  ok: boolean;
  account: string;
  accountId: string;
  dbPath?: string;
  restarted?: boolean;
  message?: string;
}

// ---------------------------------------------------------------------------
// 跨机器迁移包
// ---------------------------------------------------------------------------

/** 字节数 + 文件数。 */
export interface TransferBytes {
  bytes: number;
  files: number;
}

/** 一个可导出的工作区（＝ projects/ 下的一个目录）。 */
export interface TransferWorkspace {
  slug: string;
  cwd: string;
  title: string;
  sessions: number;
  bytes: number;
  files: number;
}

export interface TransferScanItem {
  key: string;
  label: string;
  path: string;
  isDir: boolean;
  bytes: number;
  files: number;
  exists?: boolean;
  optional?: boolean;
}

export interface TransferScan {
  edition: string;
  editionLabel: string;
  dataDir: string;
  uid: string | null;
  workspaces: TransferWorkspace[];
  workspaceCount: number;
  sessionFiles: number;
  config: TransferScanItem[];
  extras: {
    blobs: TransferBytes;
    fileHistory: TransferBytes;
    workspaceSnapshots: TransferBytes;
    tasks: TransferBytes;
    artifactIndex: TransferBytes;
    database: { bytes: number };
  };
  scannedAt: number;
}

export interface TransferExportOptions {
  slugs: string[];
  includeConfig: boolean;
  includePlugins: boolean;
  includeFileHistory: boolean;
  includeWorkspaceSnapshots: boolean;
  includeCredentials: boolean;
}

export interface TransferExportResult {
  path: string;
  bytes: number;
  rawBytes: number;
  sessions: number;
  workspaces: number;
  blobs: number;
  files: number;
  skipped: string[];
  credentials: boolean;
}

export interface TransferPreviewSession {
  sid: string;
  title: string;
  slug: string;
  updatedAt: number;
  files: number;
  bytes: number;
  exists: boolean;
}

export interface TransferPreviewConfig {
  key: string;
  label: string;
  isDir: boolean;
  incoming: number;
  incomingBytes: number;
  missingLocally: number;
  topItems: number;
  sample: string[];
}

export interface TransferPreview {
  ok: boolean;
  path: string;
  manifest: Record<string, unknown>;
  source: {
    edition?: string;
    editionLabel?: string;
    hostname?: string;
    os?: string;
    uid?: string;
    dataDir?: string;
  } | null;
  options: Record<string, boolean> | null;
  target: { edition: string; editionLabel: string; dataDir: string; uid: string | null };
  sessions: TransferPreviewSession[];
  summary: {
    sessions: { total: number; new: number; existing: number };
    blobs: { total: number; missing: number; bytesTotal: number; bytesMissing: number };
    config: TransferPreviewConfig[];
    db: Record<string, { incoming: number; existing: number; new: number }>;
    dbNew: number;
    credentials: { uid?: string; nickname?: string; hasAccessToken?: boolean } | null;
  };
  warnings: string[];
}

export interface TransferImportOptions {
  sessionIds?: string[];
  applySessions: boolean;
  applyBlobs: boolean;
  applyConfig: boolean;
  configKeys?: string[];
  applyDb: boolean;
  applyCredentials: boolean;
  /** 目标已有同名文件时是否覆盖（默认只补缺失）。 */
  overwrite: boolean;
  /** 把会话置为「共享」（user_id 清空），换账号/换机器都看得见。 */
  shareSessions: boolean;
}

export interface TransferImportResult {
  ok: boolean;
  path: string;
  sessions: { files: number; bytes: number; skipped: number; ids: number; shared: boolean };
  blobs: { files: number; bytes: number; skipped: number };
  config: {
    newFiles: number;
    mergedLeaves: number;
    skipped: number;
    bytes: number;
    keys: string[];
  };
  db: Record<string, { inserted: number; skipped: number; total: number }>;
  credentials: { written: boolean };
  backup: { dir: string; files: number; bytes: number };
  errors: string[];
  notes: string[];
}

// ---------------------------------------------------------------------------
// 缓存迁移（家目录跨盘搬迁 + 目录联接）
// ---------------------------------------------------------------------------

/** 一个待迁移的家目录数据目录。 */
export interface CacheDirStatus {
  /** 目录名，如 .workbuddy。 */
  name: string;
  /** 展示名，如「国内版 WorkBuddy」。 */
  label: string;
  path: string;
  exists: boolean;
  /** 已经是目录联接。 */
  isLink: boolean;
  linkTarget: string | null;
  /** 遗留的 .moved-* 备份目录。 */
  backup: string | null;
  files: number;
  bytes: number;
  movable: boolean;
  sizeText: string;
  /** 这个目录的持有者应用此刻在跑（迁它之前必须先退掉那个应用）。 */
  held: boolean;
  /** 持有者进程名（held 为真时），如 WorkBuddy.exe。 */
  heldBy: string[];
}

export interface CacheMoveDrive {
  letter: string;
  free: number;
  total: number;
  system: boolean;
  freeText: string;
  totalText: string;
}

export interface CacheMovePlan {
  supported: boolean;
  platformNote: string | null;
  home: string;
  destDefault: string;
  dirs: CacheDirStatus[];
  totalFiles: number;
  totalBytes: number;
  totalText: string;
  /** 必须退出的进程；非空时 canRun 为 false。 */
  blocking: string[];
  /** 建议退出的进程（不阻塞）。 */
  warnings: string[];
  canRun: boolean;
  blockedReason: string | null;
  drives: CacheMoveDrive[];
  hasDest: boolean;
}

export interface CacheMoveStep {
  name: string;
  ok: boolean;
  message: string;
}

/** 一条迁移目标：迁哪个目录 + 它自己的目标根目录。 */
export interface CacheMoveTarget {
  /** 目录名，如 .workbuddy。 */
  name: string;
  /** 目标根目录；最终落点 = `<dest>\\<name>`。 */
  dest: string;
}

/** 一个目录的最终落点。 */
export interface CacheMovePlaced {
  name: string;
  from: string;
  to: string;
  files: number;
  bytes: number;
}

export interface CacheMoveResult {
  ok: boolean;
  moved: string[];
  backups: string[];
  logs: CacheMoveStep[];
  /** 每个目录实际搬到了哪里（两个版本可以落在不同的盘）。 */
  placed: CacheMovePlaced[];
}

export interface CacheMoveRollbackResult {
  ok: boolean;
  restored: string[];
  logs: CacheMoveStep[];
  error?: string | null;
  /** 原路径未能恢复，需要手动处理；此时不可清理备份。 */
  partial?: boolean;
}

export interface CacheMoveProgress {
  phase: string;
  detail: string;
  index: number;
  total: number;
  percent: number;
}

export interface CacheBackupItem {
  path: string;
  name: string;
  files: number;
  bytes: number;
  sizeText: string;
}

export interface CacheVerifyResult {
  dirs: CacheDirStatus[];
  blocking: string[];
  warnings: string[];
  backups: CacheBackupItem[];
}

export interface CacheMoveCleanupResult {
  ok: boolean;
  removed: string[];
  logs: CacheMoveStep[];
}

// ---------------------------------------------------------------------------
// 更新防护
// ---------------------------------------------------------------------------

export interface UpdateGuardCacheFile {
  /** 所在暂存目录（会暂存到两个位置）。 */
  dir: string;
  name: string;
  bytes: number;
  sizeText: string;
  modified: string;
}

export type UpdateGuardEdition = (typeof EDITIONS)[number]["value"];

/** 一个 WorkBuddy 安装目录的身份（从 product.json 读出来）。 */
export interface UpdateGuardInstall {
  dir: string;
  /** "domestic" | "international"；读不到就是 null。 */
  edition: UpdateGuardEdition | null;
  label: string;
  dataDirName: string | null;
  endpoint: string | null;
  isOversea: boolean | null;
  version: string | null;
  /** 目录里存在哪些启动器 exe。 */
  exes: string[];
  /** 最终生效值：`settings.json` 用户设置优先，其次 `product.json`。false 才是已关掉。 */
  startupUpdate: boolean | null;
  /** 单独把最高优先级那层（settings.json）的值带出来，便于排查「改了没生效」。 */
  userFlag: boolean | null;
  /** 身份与目录里的 exe 对不上时的提醒。 */
  warning: string | null;
}

export interface UpdateGuardStatus {
  supported: boolean;
  platformNote: string | null;
  /** 双版防护通过更新源、启动设置、暂存包和目录冻结的全部核验。 */
  disabled: boolean;
  envName: string;
  envValue: string | null;
  blackhole: string;
  /** 会暂存更新包的所有目录（两个）。 */
  cacheDirs: string[];
  cacheFiles: UpdateGuardCacheFile[];
  cacheBytes: number;
  cacheText: string;
  /** 暂存目录里还有「会被应用」的包。 */
  cacheActive: boolean;
  /** 暂存目录是不是已被冻结（显式拒绝写入）。这一层与版本无关。 */
  cacheFrozen: boolean;
  /** 旧版服务端不返回以下字段。 */
  cachePartiallyFrozen?: boolean;
  cacheError?: string | null;
  manualDirs?: string[];
  /** 用户选择的范围，不能用来断言设置已经生效。 */
  protectedEditions?: UpdateGuardEdition[];
  preferencesError?: string | null;
  installs: UpdateGuardInstall[];
  /** 还没关掉「启动静默更新」的安装数。 */
  installsNeedingPatch: number;
  running: string[];
}

export interface UpdateGuardActionResult {
  ok: boolean;
  disabled?: boolean;
  quarantined: string[];
  freed: number;
  freedText: string;
  /** 被改了 product.json 的版本名。 */
  patched?: string[];
  /** 改 product.json 失败的原因。 */
  patchErrors?: string[];
  status: UpdateGuardStatus;
}
