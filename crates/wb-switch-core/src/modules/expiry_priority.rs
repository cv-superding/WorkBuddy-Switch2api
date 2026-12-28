//! 临期积分优先选号（反代）。
//!
//! 目标：在用户指定的截止日前，把「最先到期的那批积分」先用掉——
//! 按 Asia/Shanghai 自然日把临期包分桶，桶内按「这批积分的剩余总量」降序，
//! 越早到期的桶排越前；没有临期包的账号排在最后，回退为原来的均匀轮转。
//!
//! 设计约束（与 `proxy.rs` 的既有行为保持一致）：
//! - 开关默认关闭；关闭、快照过期、扫描失败时一律回退匀速轮转；
//! - 快照只存 uid / 到期日 / 总量 / 时间，**不落任何 token**；
//! - 排序只影响「首次分配」的轮转兜底步骤，会话粘性（`STICKY_TTL`）原样保留。

use chrono::{FixedOffset, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::modules::config::{atomic_write, store_dir};
use crate::modules::credits;
use crate::modules::edition::Edition;

/// 快照有效期：5 分钟。缩短 TTL 让「临期积分已用完」的账号尽快退出优先顺序，
/// 过期后回退匀速轮转（后台自动重扫会在快照过期或当前账号余量不足时补扫）。
pub const SNAPSHOT_TTL_MS: i64 = 5 * 60 * 1000;

/// 后台自动检查周期：4 分钟，略短于 5 分钟的快照 TTL，避免快照过期后出现空窗。
pub const AUTO_RESCAN_CHECK_INTERVAL: Duration = Duration::from_secs(4 * 60);
/// 当前反代在用账号的临期包剩余总量 ≤ 该阈值时，触发一次全量重扫（积分）。
pub const DEFAULT_LOW_CREDIT_THRESHOLD: f64 = 50.0;
/// 同一版本+同一账号两次自动重扫的最小间隔，防止过期补扫与会话粘性下反复全量扫。
const AUTO_RESCAN_MIN_INTERVAL_MS: i64 = 5 * 60 * 1000;
/// 后台防抖记录：key = `edition:uid:reason`（reason = `expired` / `low`）。
/// 同一版本+同一账号在最小间隔内只触发一次全量重扫，避免过期补扫与低余量重扫反复打上游。
static AUTO_RESCAN_LAST: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();

/// 检查是否允许触发一次全量重扫；允许时写入时间戳。
fn auto_rescan_allowed(key: &str, now: i64) -> bool {
    let states = AUTO_RESCAN_LAST.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = states.lock().unwrap_or_else(|e| e.into_inner());
    if guard
        .get(key)
        .is_some_and(|last| now.saturating_sub(*last) < AUTO_RESCAN_MIN_INTERVAL_MS)
    {
        return false;
    }
    guard.insert(key.to_string(), now);
    true
}

fn state_path() -> PathBuf {
    store_dir().join("expiry_priority_state.json")
}

/// 按版本拆分的快照路径，避免国内/国际两档互相覆盖。
/// 老版本只有单文件 `expiry_priority_state.json`，读取时仍兼容它。
fn state_path_for(edition: &str) -> PathBuf {
    let file = match edition {
        "international" => "expiry_priority_state.international.json",
        _ => "expiry_priority_state.domestic.json",
    };
    store_dir().join(file)
}

/// 读取指定版本的快照文件（优先分档文件，仅分档文件缺失时才兼容老的单文件；不存在/损坏返回 `None`）。
pub fn load_state_for(edition: &str) -> Option<ExpiryPriorityState> {
    let path = state_path_for(edition);
    if path.exists() {
        return std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<ExpiryPriorityState>(&text).ok());
    }
    // 兼容升级前遗留的单文件快照：仅当 key 带该版本前缀时才认，防止两档误用同一份榜。
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|text| serde_json::from_str::<ExpiryPriorityState>(&text).ok())
        .filter(|s| s.key.starts_with(&format!("{edition}:")))
}

/// 读取默认快照（保留给旧调用点/测试）。
pub fn load_state() -> Option<ExpiryPriorityState> {
    load_state_for("domestic").or_else(|| {
        std::fs::read_to_string(state_path())
            .ok()
            .and_then(|text| serde_json::from_str::<ExpiryPriorityState>(&text).ok())
    })
}

/// 写指定版本的快照文件（原子写，只存脱敏摘要）。
pub fn save_state_for(edition: &str, state: &ExpiryPriorityState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    atomic_write(&state_path_for(edition), &text).map_err(|e| e.to_string())?;
    Ok(())
}

/// 写默认快照（保留给旧调用点/测试）。
pub fn save_state(state: &ExpiryPriorityState) -> Result<(), String> {
    save_state_for("domestic", state)
}

/// 单个到期桶。`day` 是 Asia/Shanghai 自然日（Unix 毫秒的当日 00:00）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExpiryBucket {
    /// 该桶所属自然日（Asia/Shanghai 当日 00:00 的 Unix 毫秒）。分桶与排序都按它比。
    pub day: i64,
    /// 该桶内最早到期的积分包时刻（Unix 毫秒）。
    pub earliest_expire_at: i64,
    /// 该桶内所有未过期、剩余 > 0 的包剩余量之和。
    pub total: f64,
    /// 该桶内的包明细（仅用于前端展示，不进选号）。
    #[serde(default)]
    pub packages: Vec<ExpiryPackage>,
}

/// 桶内一个积分包的摘要（脱敏：无 token、无原始响应）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExpiryPackage {
    pub name: String,
    pub remaining: f64,
    pub expire_at: i64,
}

/// 一个账号的临期摘要（来自 `get_credit_expiry` 的 `resources`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccountExpiryRank {
    pub account_id: String,
    pub account_name: String,
    /// 账号的临期桶（每个自然日一个），已按 `earliest_expire_at` 升序。
    #[serde(default)]
    pub buckets: Vec<ExpiryBucket>,
    /// 所有临期包的剩余总量（降序排序键的桶外聚合值）。
    pub total_expiring: f64,
    /// 截至今的 `earliest_expire_at`（无临期桶时缺省）。
    #[serde(default)]
    pub earliest_expire_at: Option<i64>,
}

impl AccountExpiryRank {
    /// 是否参与「临期优先」排序。没有临期包的账号排最后。
    pub fn is_ranked(&self) -> bool {
        self.earliest_expire_at.is_some()
    }
}

/// 快照文件结构。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExpiryPriorityState {
    /// 扫描时间（Unix 毫秒）。
    #[serde(default)]
    pub scanned_at: i64,
    /// 截止日（`YYYY-MM-DD`，Asia/Shanghai），快照只在这个截止日内有效。
    #[serde(default)]
    pub deadline: String,
    /// 缓存键：版本 + 截止日，配置变化时使旧快照失效。
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub accounts: Vec<AccountExpiryRank>,
}

/// 计算某个时间戳在 Asia/Shanghai 的「自然日零点」（Unix 毫秒）。
fn shanghai_day_start_ms(ts_ms: i64) -> i64 {
    let offset = FixedOffset::east_opt(8 * 3600).expect("UTC+8 offset");
    let dt = match offset.timestamp_millis_opt(ts_ms).single() {
        Some(dt) => dt,
        None => return ts_ms,
    };
    let naive = dt.date_naive().and_hms_opt(0, 0, 0).expect("midnight");
    offset
        .from_local_datetime(&naive)
        .single()
        .map(|local| local.timestamp_millis())
        .unwrap_or(ts_ms)
}

/// 把一个日期字符串（`YYYY-MM-DD`，按 Asia/Shanghai 理解）解析为当天 23:59:59.999 的 Unix 毫秒。
///
/// 非法日期返回 `None`（与前端 `cutoffEndOfDay` 的口径一致：宽进严出，非法输入直接回退）。
pub fn deadline_end_ms(deadline: &str) -> Option<i64> {
    let trimmed = deadline.trim();
    // 严格 YYYY-MM-DD：chrono 的日期解析会接受 `2027-1-5` 这类宽松写法，这里先卡格式。
    let bytes = trimmed.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if bytes
        .iter()
        .enumerate()
        .any(|(index, byte)| (index != 4 && index != 7) && !byte.is_ascii_digit())
    {
        return None;
    }
    let date = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d").ok()?;
    let offset = FixedOffset::east_opt(8 * 3600)?;
    let end_of_day = date.and_hms_milli_opt(23, 59, 59, 999)?;
    offset
        .from_local_datetime(&end_of_day)
        .single()
        .map(|local| local.timestamp_millis())
}

/// 从 `get_credit_expiry` 的返回值（`resources`）提炼一个账号的临期桶。
///
/// 筛选口径与「积分到期查询」一致但更严格：
/// - 剩余量 > 0；`expireAt` 存在且 ≤ 截止日 23:59:59；且**没有过期**（`!expired`）。
///   （到期查询把「已过期但仍有余额」的包也计入历史统计；排序不能把已作废的包算进去。）
/// - 按 Asia/Shanghai 自然日分桶，桶键升序；桶内明细按 `expire_at` 升序、剩余量降序。
pub fn build_account_rank(
    account_id: &str,
    account_name: &str,
    credit: &Value,
    deadline_end_ms: i64,
) -> AccountExpiryRank {
    let mut by_day: HashMap<i64, ExpiryBucket> = HashMap::new();
    if let Some(resources) = credit.get("resources").and_then(Value::as_array) {
        for resource in resources {
            let Some(remaining) = resource.get("remaining").and_then(Value::as_f64) else {
                continue;
            };
            if remaining <= 0.0 {
                continue;
            }
            if resource.get("expired").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(expire_at) = resource.get("expireAt").and_then(Value::as_i64) else {
                continue;
            };
            if expire_at > deadline_end_ms {
                continue;
            }
            let day = shanghai_day_start_ms(expire_at);
            let bucket = by_day.entry(day).or_insert_with(|| ExpiryBucket {
                day,
                earliest_expire_at: expire_at,
                total: 0.0,
                packages: Vec::new(),
            });
            bucket.earliest_expire_at = bucket.earliest_expire_at.min(expire_at);
            bucket.total += remaining;
            bucket.packages.push(ExpiryPackage {
                name: resource
                    .get("packageName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                remaining,
                expire_at,
            });
        }
    }
    let mut buckets: Vec<ExpiryBucket> = by_day.into_values().collect();
    buckets.sort_by(|a, b| {
        a.day
            .cmp(&b.day)
            .then_with(|| b.total.partial_cmp(&a.total).unwrap_or(Ordering::Equal))
    });
    for bucket in &mut buckets {
        bucket.packages.sort_by(|a, b| {
            a.expire_at
                .cmp(&b.expire_at)
                .then_with(|| b.remaining.partial_cmp(&a.remaining).unwrap_or(Ordering::Equal))
        });
    }
    let total_expiring = buckets.iter().map(|b| b.total).sum::<f64>();
    let earliest_expire_at = buckets.iter().map(|b| b.earliest_expire_at).min();
    AccountExpiryRank {
        account_id: account_id.to_string(),
        account_name: account_name.to_string(),
        buckets,
        total_expiring,
        earliest_expire_at,
    }
}

/// 给账号排序用的比较函数（临期优先）。
///
/// 排序键：
/// 1. 有临期桶的排在无临期桶之前；
/// 2. 比较各自的**第一个桶（最早到期）**：`earliest_expire_at` 更早者在前；
///    同一天到期时，该桶的剩余总量更大者在前；
/// 3. 全部打平时按 `account_id` 升序，保证稳定、可复现。
///
/// 一个账号只用第一个桶参与排序——桶过期后自然切入下一桶，语义就是
/// 「最先到期的先消耗完，再看下一档」。
pub fn compare_ranks(a: &AccountExpiryRank, b: &AccountExpiryRank) -> Ordering {
    match (a.buckets.first(), b.buckets.first()) {
        (Some(left), Some(right)) => left
            .day
            .cmp(&right.day)
            .then_with(|| right.total.partial_cmp(&left.total).unwrap_or(Ordering::Equal)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
    .then_with(|| a.account_id.cmp(&b.account_id))
}

/// 把一批账号 rank 排成临期优先的顺序。
pub fn sort_ranks(ranks: &mut [AccountExpiryRank]) {
    ranks.sort_by(compare_ranks);
}

/// 从快照里取出「优先账号顺序」（uid 列表，已按临期优先排序）。
///
/// `key` 是缓存键（版本 + 截止日）。命中条件：`state.key == key` 且未过期。
pub fn priority_order(state: &ExpiryPriorityState, key: &str, now_ms: i64) -> Option<Vec<String>> {
    if state.key != key {
        return None;
    }
    if state.scanned_at <= 0 || now_ms.saturating_sub(state.scanned_at) > SNAPSHOT_TTL_MS {
        return None;
    }
    let mut ranks = state.accounts.clone();
    sort_ranks(&mut ranks);
    Some(ranks.into_iter().map(|rank| rank.account_id).collect())
}

/// 扫描结果的结构化输出（供前端与命令层使用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub ok: bool,
    pub scanned_at: i64,
    pub deadline: String,
    pub key: String,
    pub accounts: Vec<AccountExpiryRank>,
}

/// 缓存键：版本 + 截止日。快照只在这个键匹配时有效。
pub fn cache_key(edition: &str, deadline: &str) -> String {
    format!("{edition}:{}", deadline.trim())
}

/// 只读读取已落盘的临期快照（不查上游、不写盘）。
/// 仅当快照的 key 与当前 `edition:deadline` 一致时返回，否则由前端提示重新扫描。
/// 过期的快照仍原样返回（带上 `scanned_at`），让弹窗能显示「已过期」提示。
pub fn load_snapshot(edition: &str, deadline: &str) -> Option<ScanResult> {
    let state = load_state_for(edition)?;
    if state.key != cache_key(edition, deadline) {
        return None;
    }
    Some(ScanResult {
        ok: true,
        scanned_at: state.scanned_at,
        deadline: state.deadline,
        key: state.key,
        accounts: state.accounts,
    })
}

/// 快照行的账号键：取上游 `uid`（与反代选号池槽位一致），缺 `uid` 才退回本地 `id`。
fn snapshot_account_id(account: &Value) -> String {
    account
        .get("uid")
        .and_then(Value::as_str)
        .filter(|uid| !uid.is_empty())
        .or_else(|| account.get("id").and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

/// 剔除剩余量 ≤ 阈值的积分包，避免「快用完的临期包」继续占着临期榜队首。
/// 阈值 ≤ 0 时不过滤。保留无 `remaining` 字段的项（后续 `build_account_rank` 会忽略）。
pub fn filter_resources_above_threshold(credit: &Value, threshold: f64) -> Value {
    let mut filtered = credit.clone();
    if threshold <= 0.0 {
        return filtered;
    }
    if let Some(obj) = filtered.as_object_mut() {
        if let Some(resources) = obj.get_mut("resources").and_then(Value::as_array_mut) {
            resources.retain(|r| {
                r.get("remaining")
                    .and_then(Value::as_f64)
                    .map(|v| v > threshold)
                    .unwrap_or(true)
            });
        }
    }
    filtered
}

/// 对账号列表执行「到期查询」（与账号页同一链路 `get_credit_expiry`）并生成临期排行榜。
///
/// 串行查询（与 `rotate.rs` 的批量查询一致），避免并发刷新同一 token family。
/// `deadline` 非法日期直接返回 `ok=false`，不做任何上游请求。
/// `low_credit_threshold` 过滤掉剩余量 ≤ 阈值的临期包，让快用完的账号自然退到无临期包组。
pub async fn scan_accounts(
    edition: &str,
    accounts: &[Value],
    deadline: &str,
    low_credit_threshold: f64,
) -> ScanResult {
    let key = cache_key(edition, deadline);
    let deadline_end = match deadline_end_ms(deadline) {
        Some(end) => end,
        None => {
            return ScanResult {
                ok: false,
                scanned_at: 0,
                deadline: deadline.to_string(),
                key,
                accounts: Vec::new(),
            }
        }
    };
    let mut ranks = Vec::with_capacity(accounts.len());
    for account in accounts {
        // 关键：快照的 `account_id` 必须是上游 `uid`，与 `proxy.rs` 选号池的槽位键一致。
        // `accounts.json` 里每条记录另有本地 `id`，两者并不相同；若存 `id`，
        // `attempt_order` 按 uid 精确匹配时一个都命中不了，临期优先会静默退化为匀速轮转。
        let account_id = snapshot_account_id(account);
        let account_name = crate::modules::account::account_display_name(account);
        let credit_raw = credits::get_credit_expiry(account).await;
        let credit = filter_resources_above_threshold(&credit_raw, low_credit_threshold);
        let mut rank = build_account_rank(&account_id, &account_name, &credit, deadline_end);
        // 查询失败的账号（ok=false）按「无临期包」处理，不参与临期优先，但不丢行。
        if credit_raw.get("ok").and_then(Value::as_bool) != Some(true) {
            rank.buckets.clear();
            rank.earliest_expire_at = None;
            rank.total_expiring = 0.0;
        }
        ranks.push(rank);
    }
    sort_ranks(&mut ranks);
    ScanResult {
        ok: true,
        scanned_at: crate::modules::config::now_ms(),
        deadline: deadline.to_string(),
        key,
        accounts: ranks,
    }
}

/// 扫描指定版本入口的「参与反代」账号，生成临期排行榜并落盘快照。
///
/// 复用「到期查询」同一条 `get_credit_expiry` 链路（含其原有的按需刷新行为），
/// 不新增任何刷新/写入 token 的路径；快照不落 token。
pub async fn scan_for_edition(edition: Edition, deadline: &str) -> ScanResult {
    let threshold = crate::modules::proxy::load_proxy_config()
        .endpoint(edition)
        .expiry_priority
        .low_credit_threshold;
    let accounts = crate::modules::proxy::proxy_accounts_for(edition);
    scan_and_save(edition.key(), &accounts, deadline, threshold).await
}

/// 扫描并落盘快照，返回可直接给前端的排行榜。
pub async fn scan_and_save(
    edition: &str,
    accounts: &[Value],
    deadline: &str,
    low_credit_threshold: f64,
) -> ScanResult {
    let result = scan_accounts(edition, accounts, deadline, low_credit_threshold).await;
    if result.ok {
        let state = ExpiryPriorityState {
            scanned_at: result.scanned_at,
            deadline: result.deadline.clone(),
            key: result.key.clone(),
            accounts: result.accounts.clone(),
        };
        if let Err(err) = save_state_for(edition, &state) {
            eprintln!("[临期优先] 快照落盘失败：{err}");
        }
    }
    result
}

/// 后台自动重扫一轮：只查「当前反代在用账号」的临期余量，≤ 阈值时才全量重扫；
/// 快照缺失或过期时也补扫一次，避免过期后临期优先一直不恢复。
///
/// 全程复用 `get_credit_expiry`（受既有刷新锁/节流保护），不阻塞反代选号。
pub async fn run_auto_rescan_cycle() {
    let now = crate::modules::config::now_ms();
    for edition in [Edition::Domestic, Edition::International] {
        let cfg = crate::modules::proxy::load_proxy_config();
        let ep = cfg.endpoint(edition);
        let deadline = ep.expiry_priority.deadline.trim().to_string();
        if !ep.expiry_priority.enabled || deadline.is_empty() {
            continue;
        }
        let Some(deadline_end) = deadline_end_ms(&deadline) else {
            continue;
        };
        let threshold = ep.expiry_priority.low_credit_threshold;
        let accounts = crate::modules::proxy::proxy_accounts_for(edition);
        let snapshot_valid = load_state_for(edition.key()).is_some_and(|s| {
            s.key == cache_key(edition.key(), &deadline)
                && s.scanned_at > 0
                && now.saturating_sub(s.scanned_at) <= SNAPSHOT_TTL_MS
        });
        if !snapshot_valid {
            // 过期补扫也走防抖：按「版本 + 截止日」限频，避免 4 分钟检查 / 5 分钟 TTL
            // 组合下每 8 分钟无条件全量扫一次；同时保证过期后最多约 5 分钟恢复。
            let key = format!("{}:{}:expired", edition.key(), deadline);
            if auto_rescan_allowed(&key, now) {
                scan_and_save(edition.key(), &accounts, &deadline, threshold).await;
            }
            continue;
        }
        let preview = crate::modules::proxy::selection_preview(edition);
        let Some(current_uid) = preview
            .get("current_uid")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let Some(current) = accounts
            .iter()
            .find(|a| a.get("uid").and_then(Value::as_str) == Some(current_uid.as_str()))
        else {
            continue;
        };
        let credit = credits::get_credit_expiry(current).await;
        if credit.get("ok").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        // 与扫描口径严格对齐：用同一个阈值过滤掉低余量包后，当前账号已无临期包
        // （即重扫后它会掉到「无临期包」组、不再占队首）才触发全量重扫。
        // 这样「触发重扫」与「重扫会改变榜首」一致，避免对剔不掉的账号空转。
        let filtered = filter_resources_above_threshold(&credit, threshold);
        let rank = build_account_rank(&current_uid, "", &filtered, deadline_end);
        if rank.total_expiring > 0.0 {
            continue;
        }
        let now = crate::modules::config::now_ms();
        let key = format!("{}:{}:low", edition.key(), current_uid);
        if !auto_rescan_allowed(&key, now) {
            continue;
        }
        eprintln!(
            "[临期优先] 当前账号按阈值过滤后已无临期包（阈值 {:.2}），自动全量重扫",
            threshold
        );
        scan_and_save(edition.key(), &accounts, &deadline, threshold).await;
    }
}

/// 后台循环：每 4 分钟检查一次当前反代在用账号的临期余量。
pub async fn run_auto_rescan_loop() {
    loop {
        tokio::time::sleep(AUTO_RESCAN_CHECK_INTERVAL).await;
        run_auto_rescan_cycle().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(year: i32, month: u32, day: u32, hour: u32) -> i64 {
        let offset = FixedOffset::east_opt(8 * 3600).unwrap();
        offset
            .with_ymd_and_hms(year, month, day, hour, 0, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    fn resource(name: &str, remaining: f64, expire_at: i64, expired: bool) -> Value {
        serde_json::json!({
            "packageName": name,
            "remaining": remaining,
            "expireAt": expire_at,
            "expired": expired,
        })
    }

    #[test]
    fn groups_by_shanghai_day_and_sorts_bucket_total_descending_within_a_day() {
        let deadline = "2027-01-10";
        let deadline_end = deadline_end_ms(deadline).unwrap();
        // 三个账号都在 1 月 5 日有临期包：总量 300 / 100 / 200。
        let a = build_account_rank(
            "a",
            "账号A",
            &serde_json::json!({"resources": [resource("包A", 300.0, ts(2027, 1, 5, 12), false)]}),
            deadline_end,
        );
        let b = build_account_rank(
            "b",
            "账号B",
            &serde_json::json!({"resources": [resource("包B", 100.0, ts(2027, 1, 5, 9), false)]}),
            deadline_end,
        );
        let c = build_account_rank(
            "c",
            "账号C",
            &serde_json::json!({"resources": [resource("包C", 200.0, ts(2027, 1, 5, 23), false)]}),
            deadline_end,
        );
        let mut ranks = vec![b, c, a];
        sort_ranks(&mut ranks);
        let ids: Vec<&str> = ranks.iter().map(|r| r.account_id.as_str()).collect();
        // 同一天：最早到期时刻都是 1/5，桶内总量大的在前（300 → 200 → 100）。
        assert_eq!(ids, ["a", "c", "b"]);
    }

    #[test]
    fn earlier_day_bucket_comes_before_larger_later_bucket() {
        let deadline_end = deadline_end_ms("2027-01-10").unwrap();
        let early = build_account_rank(
            "early",
            "早到期",
            &serde_json::json!({"resources": [resource("包", 50.0, ts(2027, 1, 3, 10), false)]}),
            deadline_end,
        );
        let late = build_account_rank(
            "late",
            "晚到期",
            &serde_json::json!({"resources": [resource("包", 5000.0, ts(2027, 1, 8, 10), false)]}),
            deadline_end,
        );
        let mut ranks = vec![late.clone(), early.clone()];
        sort_ranks(&mut ranks);
        assert_eq!(ranks[0].account_id, "early");
        assert_eq!(ranks[1].account_id, "late");
    }

    #[test]
    fn excludes_expired_and_after_deadline_and_zero_remaining_packages() {
        let deadline_end = deadline_end_ms("2027-01-10").unwrap();
        let rank = build_account_rank(
            "x",
            "混合",
            &serde_json::json!({"resources": [
                resource("已过期", 999.0, ts(2027, 1, 1, 10), true),
                resource("超截止日", 999.0, ts(2027, 1, 11, 10), false),
                resource("零剩余", 0.0, ts(2027, 1, 5, 10), false),
                resource("长期有效", 999.0, ts(2028, 1, 1, 10), false),
                resource("有效", 10.0, ts(2027, 1, 5, 10), false),
            ]}),
            deadline_end,
        );
        assert_eq!(rank.total_expiring, 10.0);
        assert_eq!(rank.buckets.len(), 1);
        assert_eq!(rank.buckets[0].packages.len(), 1);
        assert!(rank.is_ranked());
    }

    #[test]
    fn accounts_without_expiring_packages_rank_last() {
        let deadline_end = deadline_end_ms("2027-01-10").unwrap();
        let none = build_account_rank("none", "无临期", &serde_json::json!({"resources": []}), deadline_end);
        let some = build_account_rank(
            "some",
            "有临期",
            &serde_json::json!({"resources": [resource("包", 1.0, ts(2027, 1, 5, 10), false)]}),
            deadline_end,
        );
        let mut ranks = vec![none.clone(), some.clone()];
        sort_ranks(&mut ranks);
        assert_eq!(ranks[0].account_id, "some");
        assert_eq!(ranks[1].account_id, "none");
        assert!(!none.is_ranked());
    }

    #[test]
    fn multi_bucket_account_uses_its_earliest_bucket_for_ranking() {
        let deadline_end = deadline_end_ms("2027-01-10").unwrap();
        // 两账号最早桶都是 1/5，但 multi 的 1/5 桶只有 80 分 → one 的 1/5 桶 100 分排前；
        // multi 后面 1/6 的 300 分不影响这一轮排序（它会等 1/5 桶用完后才轮到）。
        let one = build_account_rank(
            "one",
            "一个桶",
            &serde_json::json!({"resources": [resource("包", 100.0, ts(2027, 1, 5, 10), false)]}),
            deadline_end,
        );
        let multi = build_account_rank(
            "multi",
            "两个桶",
            &serde_json::json!({"resources": [
                resource("包1", 80.0, ts(2027, 1, 5, 10), false),
                resource("包2", 300.0, ts(2027, 1, 6, 10), false),
            ]}),
            deadline_end,
        );
        let mut ranks = vec![multi.clone(), one.clone()];
        sort_ranks(&mut ranks);
        assert_eq!(ranks[0].account_id, "one");
        assert_eq!(ranks[1].account_id, "multi");
        // 单看各自最早桶：multi 的 1/5 桶 80 分。
        assert_eq!(multi.buckets[0].total, 80.0);
        assert_eq!(one.buckets[0].total, 100.0);
    }

    #[test]
    fn earlier_day_wins_even_when_later_day_account_has_more_total() {
        let deadline_end = deadline_end_ms("2027-01-10").unwrap();
        let early = build_account_rank(
            "early",
            "早到期",
            &serde_json::json!({"resources": [resource("包", 10.0, ts(2027, 1, 3, 10), false)]}),
            deadline_end,
        );
        let late = build_account_rank(
            "late",
            "晚到期",
            &serde_json::json!({"resources": [resource("包", 5000.0, ts(2027, 1, 8, 10), false)]}),
            deadline_end,
        );
        let mut ranks = vec![late, early];
        sort_ranks(&mut ranks);
        assert_eq!(ranks[0].account_id, "early");
    }

    #[test]
    fn priority_order_returns_none_when_snapshot_expired_or_key_mismatch() {
        let now = 1_000_000_000i64;
        let state = ExpiryPriorityState {
            scanned_at: now - 60_000,
            deadline: "2027-01-10".to_string(),
            key: "domestic:2027-01-10".to_string(),
            accounts: vec![],
        };
        assert!(priority_order(&state, "domestic:2027-01-10", now).is_some());
        assert!(priority_order(&state, "international:2027-01-10", now).is_none());
        let stale = ExpiryPriorityState {
            scanned_at: now - SNAPSHOT_TTL_MS - 1,
            ..state.clone()
        };
        assert!(priority_order(&stale, "domestic:2027-01-10", now).is_none());
    }

    #[test]
    fn snapshot_account_id_uses_upstream_uid_not_local_id() {
        let acc = serde_json::json!({
            "id": "local-record-id",
            "uid": "upstream-uid",
            "note": "zsm",
            "nickname": "177****6762",
        });
        assert_eq!(snapshot_account_id(&acc), "upstream-uid");
        let legacy = serde_json::json!({ "id": "local-only-id" });
        assert_eq!(snapshot_account_id(&legacy), "local-only-id");
    }

    #[test]
    fn deadline_end_is_23_59_59_999_in_shanghai_and_rejects_bad_dates() {
        let end = deadline_end_ms("2027-01-10").unwrap();
        // 1/10 23:59:59.999 UTC+8 = 1/10 15:59:59.999 UTC
        let expected = chrono::Utc
            .with_ymd_and_hms(2027, 1, 10, 15, 59, 59)
            .single()
            .unwrap()
            .timestamp_millis()
            + 999;
        assert_eq!(end, expected);
        assert!(deadline_end_ms("").is_none());
        assert!(deadline_end_ms("2027-02-30").is_none());
        assert!(deadline_end_ms("2027-1-5").is_none());
    }

    #[test]
    fn shanghai_day_boundary_splits_utc_split_just_after_midnight() {
        // 2027-01-05 00:30 UTC+8 属于 1/5 的桶；1/5 00:30 之前（1/4 23:30 UTC+8）属于 1/4 的桶。
        let deadline_end = deadline_end_ms("2027-01-10").unwrap();
        let rank = build_account_rank(
            "x",
            "跨天",
            &serde_json::json!({"resources": [
                resource("1/4", 10.0, ts(2027, 1, 4, 23), false),
                resource("1/5", 20.0, ts(2027, 1, 5, 1), false),
            ]}),
            deadline_end,
        );
        assert_eq!(rank.buckets.len(), 2);
        assert!(rank.buckets[0].earliest_expire_at < rank.buckets[1].earliest_expire_at);
        assert_eq!(rank.buckets[0].total, 10.0);
        assert_eq!(rank.buckets[1].total, 20.0);
    }

    #[test]
    fn filter_resources_above_threshold_drops_low_remaining_packages() {
        let credit = serde_json::json!({
            "ok": true,
            "resources": [
                resource("高余量", 120.0, ts(2027, 1, 5, 12), false),
                resource("刚好阈值", 50.0, ts(2027, 1, 4, 12), false),
                resource("低余量", 20.0, ts(2027, 1, 3, 12), false),
            ]
        });
        let filtered = filter_resources_above_threshold(&credit, DEFAULT_LOW_CREDIT_THRESHOLD);
        assert_eq!(filtered["ok"], true);
        let items = filtered["resources"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["packageName"], "高余量");
        // 阈值 ≤ 0 不过滤
        assert_eq!(filter_resources_above_threshold(&credit, 0.0)["resources"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn low_remaining_account_falls_behind_accounts_with_usable_expiring_packages() {
        let deadline_end = deadline_end_ms("2027-01-10").unwrap();
        let credit = serde_json::json!({
            "ok": true,
            "resources": [resource("快用完", 40.0, ts(2027, 1, 2, 12), false)]
        });
        let filtered = filter_resources_above_threshold(&credit, DEFAULT_LOW_CREDIT_THRESHOLD);
        let low = build_account_rank("u-low", "快用完", &filtered, deadline_end);
        let rich = build_account_rank(
            "u-rich",
            "仍有余量",
            &serde_json::json!({"resources": [resource("还能用", 200.0, ts(2027, 1, 8, 12), false)]}),
            deadline_end,
        );
        let mut ranks = vec![low, rich];
        sort_ranks(&mut ranks);
        assert_eq!(ranks[0].account_id, "u-rich");
        assert_eq!(ranks[1].account_id, "u-low");
        assert!(ranks[1].buckets.is_empty());
        assert_eq!(ranks[1].total_expiring, 0.0);
    }

    #[test]
    fn snapshots_are_isolated_per_edition_and_legacy_single_file_falls_back() {
        // 串行锁 + 临时 home，绝不碰用户真实 ~/.wb-switch。
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let old_home = std::env::var_os("WB_SWITCH_HOME_OVERRIDE");
        let temp_home = std::env::temp_dir().join(format!(
            "wb-switch-expiry-snapshot-test-{}",
            crate::modules::config::now_ms()
        ));
        std::fs::create_dir_all(temp_home.join(".wb-switch")).unwrap();
        std::env::set_var("WB_SWITCH_HOME_OVERRIDE", &temp_home);
        struct HomeGuard(Option<std::ffi::OsString>, std::path::PathBuf);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(v) => std::env::set_var("WB_SWITCH_HOME_OVERRIDE", v),
                    None => std::env::remove_var("WB_SWITCH_HOME_OVERRIDE"),
                }
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }
        let _home = HomeGuard(old_home, temp_home.clone());

        let domestic = ExpiryPriorityState {
            scanned_at: 1000,
            deadline: "2027-01-10".into(),
            key: "domestic:2027-01-10".into(),
            accounts: vec![AccountExpiryRank {
                account_id: "u-dom".into(),
                account_name: "国内号".into(),
                buckets: vec![],
                total_expiring: 0.0,
                earliest_expire_at: None,
            }],
        };
        let international = ExpiryPriorityState {
            scanned_at: 2000,
            deadline: "2027-01-10".into(),
            key: "international:2027-01-10".into(),
            accounts: vec![AccountExpiryRank {
                account_id: "u-intl".into(),
                account_name: "国际号".into(),
                buckets: vec![],
                total_expiring: 0.0,
                earliest_expire_at: None,
            }],
        };
        save_state_for("domestic", &domestic).unwrap();
        save_state_for("international", &international).unwrap();
        assert_eq!(load_state_for("domestic").unwrap().key, "domestic:2027-01-10");
        assert_eq!(load_state_for("international").unwrap().key, "international:2027-01-10");
        // 同一截止日互不覆盖，且各自的 load_snapshot 只读到对应档位
        assert_eq!(load_snapshot("domestic", "2027-01-10").unwrap().accounts[0].account_id, "u-dom");
        assert_eq!(load_snapshot("international", "2027-01-10").unwrap().accounts[0].account_id, "u-intl");

        // 兼容升级前的单文件快照：删除国内分档文件后，仅当 key 带 domestic 前缀时命中；
        // 国际版分档文件仍在，依然读到自己的国际榜，不受旧单文件影响。
        std::fs::remove_file(state_path_for("domestic")).unwrap();
        std::fs::write(state_path(), serde_json::to_string(&domestic).unwrap()).unwrap();
        assert_eq!(load_state_for("domestic").unwrap().key, "domestic:2027-01-10");
        assert_eq!(load_state_for("international").unwrap().key, "international:2027-01-10");
        std::fs::remove_file(state_path_for("international")).unwrap();
        assert!(load_state_for("international").is_none());
    }

    #[test]
    fn auto_rescan_debounce_limits_repeated_scans_per_key() {
        let now = crate::modules::config::now_ms();
        let key = "test-debounce:expired";
        // 用独立 key 避免与真实运行态冲突
        assert!(auto_rescan_allowed(key, now));
        assert!(!auto_rescan_allowed(key, now + 1000));
        assert!(auto_rescan_allowed(key, now + AUTO_RESCAN_MIN_INTERVAL_MS + 1));
    }
}
