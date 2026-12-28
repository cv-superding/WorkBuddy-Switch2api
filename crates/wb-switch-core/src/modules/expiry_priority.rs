//! 临期积分优先选号（反代）。
//!
//! 目标：在用户指定的截止日前，把「最先到期的那批积分」先用掉——
//! 按 Asia/Shanghai 自然日把临期包分桶，桶内按「这批积分的剩余总量」降序，
//! 越早到期的桶排越前；没有临期包的账号排在最后，回退为原来的均匀轮转。
//!
//! 设计约束（与 `proxy.rs` 的既有行为保持一致）：
//! - 开关默认关闭；关闭或无有效快照时回退匀速轮转，扫描失败保留上次有效快照；
//! - 快照只存 uid / 到期日 / 总量 / 时间，**不落任何 token**；
//! - 排序只影响「首次分配」的轮转兜底步骤，会话粘性（`STICKY_TTL`）原样保留。

use chrono::{FixedOffset, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::modules::config::{atomic_write, now_ms, store_dir};
use crate::modules::edition::Edition;
use crate::modules::{account, credits, proxy};

/// 快照有效期：5 分钟。缩短 TTL 让「临期积分已用完」的账号尽快退出优先顺序，
/// 过期后回退匀速轮转（后台自动重扫会在快照过期或当前账号余量不足时补扫）。
pub const SNAPSHOT_TTL_MS: i64 = 5 * 60 * 1000;

/// 后台自动检查周期：4 分钟，期间快照过期则回退正常轮转。
pub const AUTO_RESCAN_CHECK_INTERVAL: Duration = Duration::from_secs(4 * 60);
/// 剩余量 ≤ 该阈值的临期包不参与排序（积分）。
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

fn state_path_for(edition: Edition) -> PathBuf {
    store_dir().join(format!("expiry_priority_state.{}.json", edition.key()))
}

/// 桌面端和 HTTP 服务可能共用目录。锁独立于会被原子替换的快照，随文件句柄释放。
fn try_scan_lock(path: &Path) -> Result<File, String> {
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))
        .map_err(|e| format!("无法打开临期扫描锁：{e}"))?;
    lock.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => "该入口正在扫描临期积分，请稍后再试".to_string(),
        std::fs::TryLockError::Error(err) => format!("无法锁定临期扫描：{err}"),
    })?;
    Ok(lock)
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
    /// 该桶内的包明细（过期后须从桶内扣除）。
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
    /// 仅在返回界面时从当前账号库填充。
    #[serde(default, skip_serializing_if = "String::is_empty")]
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

/// 旧快照没有名单或阈值，无法确认来源，缺少这些字段时必须重新扫描。
#[derive(Serialize, Deserialize)]
struct ExpiryPriorityState {
    scanned_at: i64,
    deadline: String,
    key: String,
    low_credit_threshold: f64,
    selected_uids: Vec<String>,
    accounts: Vec<AccountExpiryRank>,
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

/// 扫描和读取快照都从包明细重建桶，避免同日部分包刚过期时继续按旧总量排序。
fn rank_packages(
    account_id: &str,
    packages: impl IntoIterator<Item = ExpiryPackage>,
    now: i64,
    deadline_end: i64,
    threshold: f64,
) -> AccountExpiryRank {
    let mut by_day = BTreeMap::new();
    for package in packages {
        let expire_at = package.expire_at;
        if expire_at <= now || expire_at > deadline_end || package.remaining <= threshold {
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
        bucket.total += package.remaining;
        bucket.packages.push(package);
    }
    let mut buckets: Vec<ExpiryBucket> = by_day.into_values().collect();
    for bucket in &mut buckets {
        bucket.packages.sort_by(|a, b| {
            a.expire_at.cmp(&b.expire_at).then_with(|| {
                b.remaining
                    .partial_cmp(&a.remaining)
                    .unwrap_or(Ordering::Equal)
            })
        });
    }
    let total_expiring = buckets.iter().map(|b| b.total).sum::<f64>();
    let earliest_expire_at = buckets.iter().map(|b| b.earliest_expire_at).min();
    AccountExpiryRank {
        account_id: account_id.to_string(),
        account_name: String::new(),
        buckets,
        total_expiring,
        earliest_expire_at,
    }
}

fn rank_from_credit(
    uid: &str,
    credit: &Value,
    now: i64,
    deadline_end: i64,
    threshold: f64,
) -> Result<AccountExpiryRank, String> {
    let resources = credit
        .get("resources")
        .and_then(Value::as_array)
        .filter(|_| credit.get("ok").and_then(Value::as_bool) == Some(true))
        .ok_or("有账号查询积分到期信息失败，未更新临期快照")?;
    let packages = resources.iter().filter_map(|resource| {
        if resource.get("expired").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        Some(ExpiryPackage {
            name: resource
                .get("packageName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            remaining: resource.get("remaining")?.as_f64()?,
            expire_at: resource.get("expireAt")?.as_i64()?,
        })
    });
    Ok(rank_packages(uid, packages, now, deadline_end, threshold))
}

/// 给账号排序用的比较函数（临期优先）。
///
/// 排序键：
/// 1. 有临期桶的排在无临期桶之前；
/// 2. 比较各自的**第一个桶（最早到期）**：`day` 更早者在前；
///    同一天到期时，该桶的剩余总量更大者在前；
/// 3. 全部打平时按 `account_id` 升序，保证稳定、可复现。
///
/// 一个账号只用第一个桶参与排序——桶过期后自然切入下一桶，语义就是
/// 「最先到期的先消耗完，再看下一档」。
pub fn compare_ranks(a: &AccountExpiryRank, b: &AccountExpiryRank) -> Ordering {
    match (a.buckets.first(), b.buckets.first()) {
        (Some(left), Some(right)) => left.day.cmp(&right.day).then_with(|| {
            right
                .total
                .partial_cmp(&left.total)
                .unwrap_or(Ordering::Equal)
        }),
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

/// 扫描结果的结构化输出（供前端与命令层使用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub ok: bool,
    pub scanned_at: i64,
    pub deadline: String,
    pub key: String,
    pub selected_uids: Vec<String>,
    pub low_credit_threshold: f64,
    pub accounts: Vec<AccountExpiryRank>,
}

fn normalized_selection(accounts: &[String]) -> Vec<String> {
    let mut uids = accounts.to_vec();
    uids.sort_unstable();
    uids.dedup();
    uids
}

/// 扫描开始与提交时都根据同一份已保存配置解析名单。入口版本号仅在内存中比较。
struct ScanPlan {
    edition: Edition,
    revision: String,
    min_credits: f64,
    deadline: String,
    deadline_end: i64,
    threshold: f64,
    selected_uids: Vec<String>,
    accounts: BTreeMap<String, Value>,
}

impl ScanPlan {
    fn from_saved(
        cfg: &proxy::ProxyConfig,
        edition: Edition,
        requested: Option<&str>,
        auto: bool,
    ) -> Result<Self, String> {
        let ep = cfg.endpoint(edition);
        if auto && (!ep.enabled || !proxy::is_running(edition)) {
            return Err("反代入口未运行".into());
        }
        Self::new(ep, edition, requested, now_ms(), || {
            proxy::proxy_accounts_for_config(edition, cfg)
        })
    }

    fn new(
        ep: &proxy::Endpoint,
        edition: Edition,
        requested: Option<&str>,
        now: i64,
        load_accounts: impl FnOnce() -> Vec<Value>,
    ) -> Result<Self, String> {
        let settings = &ep.expiry_priority;
        if !settings.enabled {
            return Err("请先开启并保存临期优先".into());
        }
        let deadline = settings.deadline.trim();
        if requested.is_some_and(|value| value.trim() != deadline) {
            return Err("截止日与已保存的入口设置不一致，请先保存设置".into());
        }
        let deadline_end = deadline_end_ms(deadline).ok_or("截止日格式应为 YYYY-MM-DD")?;
        if deadline_end < now {
            return Err("临期优先截止日已过，请重新设置".into());
        }
        let threshold = settings.low_credit_threshold;
        if !threshold.is_finite() || threshold < 0.0 {
            return Err("临期积分阈值无效".into());
        }
        let selected_uids = normalized_selection(&ep.accounts);
        let mut accounts = BTreeMap::new();
        for account in load_accounts() {
            let uid = account
                .get("uid")
                .and_then(Value::as_str)
                .filter(|uid| !uid.trim().is_empty())
                .ok_or("参与反代的账号缺少 UID")?
                .to_string();
            if accounts.insert(uid, account).is_some() {
                return Err("参与反代的账号 UID 重复".into());
            }
        }
        if accounts.is_empty() {
            return Err("该入口没有可查询的反代账号".into());
        }
        Ok(Self {
            edition,
            revision: ep.import_revision(edition),
            min_credits: ep.min_credits,
            deadline: deadline.into(),
            deadline_end,
            threshold,
            selected_uids,
            accounts,
        })
    }

    fn key(&self) -> String {
        format!("{}:{}", self.edition.key(), self.deadline)
    }

    fn check_request(&self, accounts: &[String], low_credit_threshold: f64) -> Result<(), String> {
        if self.threshold != low_credit_threshold
            || self.selected_uids != normalized_selection(accounts)
        {
            return Err("账号名单或临期积分阈值与已保存的入口设置不一致，请刷新后重试".into());
        }
        Ok(())
    }

    fn ensure_unchanged(&self, current: &Self) -> Result<(), String> {
        if self.edition != current.edition
            || self.deadline != current.deadline
            || self.threshold != current.threshold
            || self.min_credits != current.min_credits
            || self.revision != current.revision
            || self.selected_uids != current.selected_uids
            || !self.accounts.keys().eq(current.accounts.keys())
        {
            return Err("扫描期间入口设置或账号名单已变更，请重新扫描".into());
        }
        Ok(())
    }

    /// 查询前重读当前账号，避免在上一条查询期间被取消勾选的账号仍被查询。
    async fn query(&self, uid: &str, auto: bool) -> Result<AccountExpiryRank, String> {
        let account = proxy::with_proxy_config(|cfg| {
            let mut current = Self::from_saved(cfg, self.edition, Some(&self.deadline), auto)?;
            self.ensure_unchanged(&current)?;
            current
                .accounts
                .remove(uid)
                .ok_or_else(|| "账号已不在反代名单内".into())
        })?;
        let credit = credits::get_credit_expiry(&account).await;
        rank_from_credit(uid, &credit, now_ms(), self.deadline_end, self.threshold)
    }
}

impl ExpiryPriorityState {
    /// 前端、选号、自动补扫使用同一有效性判定。快照内的派生统计不能代替实际包明细。
    fn validated(mut self, plan: &ScanPlan, now: i64) -> Option<Self> {
        if self.key != plan.key()
            || self.deadline != plan.deadline
            || now > plan.deadline_end
            || self.low_credit_threshold != plan.threshold
            || self.selected_uids != plan.selected_uids
            || self.scanned_at <= 0
            || self.scanned_at > now
            || now - self.scanned_at >= SNAPSHOT_TTL_MS
        {
            return None;
        }
        let mut uids: Vec<_> = self.accounts.iter().map(|rank| &rank.account_id).collect();
        uids.sort_unstable();
        if !uids.into_iter().eq(plan.accounts.keys()) {
            return None;
        }
        for rank in &mut self.accounts {
            let packages = std::mem::take(&mut rank.buckets)
                .into_iter()
                .flat_map(|bucket| bucket.packages);
            *rank = rank_packages(
                &rank.account_id,
                packages,
                now,
                plan.deadline_end,
                plan.threshold,
            );
            if !rank.total_expiring.is_finite() {
                return None;
            }
        }
        sort_ranks(&mut self.accounts);
        Some(self)
    }

    fn load(path: &Path, plan: &ScanPlan, now: i64) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice::<Self>(&bytes)
            .ok()?
            .validated(plan, now)
    }

    fn into_result(mut self, plan: &ScanPlan) -> ScanResult {
        for rank in &mut self.accounts {
            rank.account_name = account::account_display_name(&plan.accounts[&rank.account_id]);
        }
        ScanResult {
            ok: true,
            scanned_at: self.scanned_at,
            deadline: self.deadline,
            key: self.key,
            accounts: self.accounts,
            selected_uids: self.selected_uids,
            low_credit_threshold: self.low_credit_threshold,
        }
    }

    fn priority_order(self) -> Option<Vec<String>> {
        let order: Vec<_> = self
            .accounts
            .into_iter()
            .filter(AccountExpiryRank::is_ranked)
            .map(|rank| rank.account_id)
            .collect();
        (!order.is_empty()).then_some(order)
    }
}

/// 临期查询必须明确指定入口，避免跨版本读取。
pub fn require_edition(key: &str) -> Result<Edition, String> {
    Edition::ALL
        .into_iter()
        .find(|item| item.key() == key)
        .ok_or_else(|| "版本必须是 domestic 或 international".to_string())
}

/// 只读有效快照。旧格式、过期或配置不符时，提示用户重新扫描。
pub fn load_snapshot(edition: Edition, deadline: &str) -> Option<ScanResult> {
    let plan =
        proxy::with_proxy_config(|cfg| ScanPlan::from_saved(cfg, edition, Some(deadline), false))
            .ok()?;
    let state = ExpiryPriorityState::load(&state_path_for(edition), &plan, now_ms())?;
    Some(state.into_result(&plan))
}

/// 无临期包的账号仍走原来的轮转逻辑。关闭时不读账号库或快照。
pub(crate) fn priority_order_for_config(
    edition: Edition,
    cfg: &proxy::ProxyConfig,
) -> Option<Vec<String>> {
    // 保存配置时会等待入口线程退出。请求线程直接复用入口配置，避免再次获取配置锁。
    let plan = ScanPlan::from_saved(cfg, edition, None, false).ok()?;
    ExpiryPriorityState::load(&state_path_for(edition), &plan, now_ms())?.priority_order()
}

/// 只在所有账号查询成功、设置仍未改变时原子替换快照。占用配置锁的范围不含上游调用。
fn commit_snapshot(
    path: &Path,
    plan: &ScanPlan,
    current: &ScanPlan,
    accounts: Vec<AccountExpiryRank>,
    scanned_at: i64,
    now: i64,
) -> Result<ScanResult, String> {
    plan.ensure_unchanged(current)?;
    let state = ExpiryPriorityState {
        scanned_at,
        deadline: plan.deadline.clone(),
        key: plan.key(),
        low_credit_threshold: plan.threshold,
        selected_uids: plan.selected_uids.clone(),
        accounts,
    }
    .validated(current, now)
    .ok_or("扫描结果已过期或不完整，未更新快照")?;
    let text = serde_json::to_string(&state).map_err(|e| format!("临期快照序列化失败：{e}"))?;
    atomic_write(path, &text).map_err(|e| format!("临期快照保存失败：{e}"))?;
    Ok(state.into_result(current))
}

async fn collect_ranks<'a, F>(
    plan: &'a ScanPlan,
    probe: Option<AccountExpiryRank>,
    mut query: impl FnMut(&'a str) -> F,
) -> Result<Vec<AccountExpiryRank>, String>
where
    F: std::future::Future<Output = Result<AccountExpiryRank, String>>,
{
    let mut ranks = Vec::with_capacity(plan.accounts.len());
    for uid in plan.accounts.keys() {
        if probe.as_ref().is_some_and(|rank| &rank.account_id == uid) {
            continue;
        }
        ranks.push(query(uid).await?);
    }
    ranks.extend(probe);
    Ok(ranks)
}

async fn scan_and_save(
    plan: &ScanPlan,
    auto: bool,
    scanned_at: i64,
    probe: Option<AccountExpiryRank>,
) -> Result<ScanResult, String> {
    let ranks = collect_ranks(plan, probe, |uid| plan.query(uid, auto)).await?;
    proxy::with_proxy_config(|cfg| {
        let current = ScanPlan::from_saved(cfg, plan.edition, Some(&plan.deadline), auto)?;
        commit_snapshot(
            &state_path_for(plan.edition),
            plan,
            &current,
            ranks,
            scanned_at,
            now_ms(),
        )
    })
}

/// 手动扫描只接受已保存的截止日、名单和阈值，入口无需正在监听。
pub async fn scan_for_edition(
    edition: Edition,
    deadline: &str,
    accounts: &[String],
    low_credit_threshold: f64,
) -> Result<ScanResult, String> {
    let plan =
        proxy::with_proxy_config(|cfg| ScanPlan::from_saved(cfg, edition, Some(deadline), false))?;
    plan.check_request(accounts, low_credit_threshold)?;
    let _lock = try_scan_lock(&state_path_for(edition))?;
    scan_and_save(&plan, false, now_ms(), None).await
}

#[derive(Debug, PartialEq)]
enum AutoCheck {
    Skip,
    Probe(String),
    FullScan,
}

/// 过期或缺失时即使没有活跃账号也要补扫。快照仍有效时，仅复查正在使用的临期账号。
fn auto_check(snapshot: Option<ExpiryPriorityState>, preview: impl FnOnce() -> Value) -> AutoCheck {
    let Some(snapshot) = snapshot else {
        return AutoCheck::FullScan;
    };
    let preview = preview();
    let Some(uid) = preview.get("current_uid").and_then(Value::as_str) else {
        return AutoCheck::Skip;
    };
    if snapshot
        .accounts
        .iter()
        .any(|rank| rank.account_id == uid && rank.is_ranked())
    {
        AutoCheck::Probe(uid.to_string())
    } else {
        AutoCheck::Skip
    }
}

async fn auto_rescan(edition: Edition) -> Result<(), String> {
    if !proxy::is_running(edition) {
        return Ok(());
    }
    let plan = proxy::with_proxy_config(|cfg| ScanPlan::from_saved(cfg, edition, None, true))?;
    let path = state_path_for(edition);
    let _lock = try_scan_lock(&path)?;
    let now = now_ms();
    let snapshot = ExpiryPriorityState::load(&path, &plan, now);
    let probe = match auto_check(snapshot, || proxy::selection_preview(edition)) {
        AutoCheck::Skip => return Ok(()),
        AutoCheck::Probe(uid) => {
            let rank = plan.query(&uid, true).await?;
            if rank.is_ranked()
                || !auto_rescan_allowed(&format!("{}:{uid}:low", edition.key()), now)
            {
                return Ok(());
            }
            Some(rank)
        }
        AutoCheck::FullScan => {
            if !auto_rescan_allowed(&format!("{}:expired", plan.key()), now) {
                return Ok(());
            }
            None
        }
    };
    scan_and_save(&plan, true, now, probe).await?;
    Ok(())
}

pub async fn run_auto_rescan_cycle() {
    for edition in Edition::ALL {
        // 关闭、设置不完整、入口停止或手动扫描占用锁均只跳过当前入口。
        let _ = auto_rescan(edition).await;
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

    fn build_account_rank(
        uid: &str,
        _name: &str,
        credit: &Value,
        deadline_end: i64,
    ) -> AccountExpiryRank {
        let mut response = credit.clone();
        response["ok"] = Value::Bool(true);
        rank_from_credit(uid, &response, ts(2027, 1, 1, 0), deadline_end, 0.0).unwrap()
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
        let none = build_account_rank(
            "none",
            "无临期",
            &serde_json::json!({"resources": []}),
            deadline_end,
        );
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
    fn threshold_and_expired_packages_are_excluded_without_trusting_the_expired_flag() {
        let now = ts(2027, 1, 4, 12);
        let end = deadline_end_ms("2027-01-10").unwrap();
        let credit = serde_json::json!({"ok": true, "resources": [
            resource("高余量", 120.0, end, false),
            resource("刚好阈值", 50.0, now + 1, false),
            resource("低余量", 20.0, now + 1, false),
            resource("刚好过期", 900.0, now, false),
            resource("已过期", 900.0, now - 1, false),
        ]});
        let rank = rank_from_credit("u", &credit, now, end, 50.0).unwrap();
        assert_eq!(rank.total_expiring, 120.0);
        assert_eq!(rank.earliest_expire_at, Some(end));
        assert_eq!(
            rank_from_credit("u", &credit, now, end, 0.0)
                .unwrap()
                .total_expiring,
            190.0
        );
        assert!(!rank_from_credit("u", &credit, now, end, 120.0)
            .unwrap()
            .is_ranked());
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("wb-expiry-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn endpoint() -> proxy::Endpoint {
        let mut ep = proxy::Endpoint::default();
        ep.expiry_priority.enabled = true;
        ep.expiry_priority.deadline = "2027-01-10".into();
        ep
    }

    fn plan_for(ep: &proxy::Endpoint) -> ScanPlan {
        ScanPlan::new(ep, Edition::Domestic, None, ts(2027, 1, 4, 12), || vec![
            serde_json::json!({"id":"local-a", "uid":"a", "note":"display-name", "access_token":"mock-private-data"}),
            serde_json::json!({"uid":"b"}),
        ]).unwrap()
    }

    fn sample_ranks(now: i64) -> Vec<AccountExpiryRank> {
        let end = deadline_end_ms("2027-01-10").unwrap();
        vec![
            build_account_rank(
                "a",
                "",
                &serde_json::json!({"resources":[
                    resource("first", 500.0, now + 1, false), resource("second", 70.0, now + 3, false)
                ]}),
                end,
            ),
            build_account_rank(
                "b",
                "",
                &serde_json::json!({"resources":[resource("third", 100.0, now + 2, false)]}),
                end,
            ),
        ]
    }

    #[test]
    fn manual_scan_checks_saved_selection_and_returns_consistent_settings() {
        let dir = TestDir::new();
        let path = dir.0.join("snapshot.json");
        let mut ep = endpoint();
        ep.accounts = vec!["b".into(), "a".into(), "b".into()];
        ep.expiry_priority.low_credit_threshold = 5.5;
        let plan = plan_for(&ep);
        let uids = vec!["a".to_string(), "b".to_string()];
        assert!(plan.check_request(&uids, 5.5).is_ok());
        assert!(plan.check_request(&uids, 6.0).is_err());
        assert!(plan.check_request(&[], 5.5).is_err());
        assert!(plan.check_request(&uids[..1], 5.5).is_err());
        let now = ts(2027, 1, 4, 12);
        let result = commit_snapshot(&path, &plan, &plan, sample_ranks(now), now, now).unwrap();
        let loaded = ExpiryPriorityState::load(&path, &plan, now)
            .unwrap()
            .into_result(&plan);
        for response in [result, loaded] {
            let json = serde_json::to_value(response).unwrap();
            assert_eq!(json["selected_uids"], serde_json::json!(uids));
            assert_eq!(json["low_credit_threshold"], 5.5);
        }
    }

    #[test]
    fn invalid_settings_and_empty_or_ambiguous_accounts_cannot_start_a_scan() {
        let now = ts(2027, 1, 4, 12);
        let ep = endpoint();
        let check = |ep: &proxy::Endpoint, date: Option<&str>, now| {
            assert!(ScanPlan::new(ep, Edition::Domestic, date, now, || panic!(
                "should not read accounts"
            ))
            .is_err());
        };
        check(&proxy::Endpoint::default(), None, now);
        check(&ep, Some("2027-01-09"), now);
        check(&ep, None, ts(2027, 1, 11, 0));
        let mut bad = ep.clone();
        bad.expiry_priority.low_credit_threshold = -0.1;
        check(&bad, None, now);
        for rows in [
            vec![],
            vec![serde_json::json!({"id":"local-only"})],
            vec![serde_json::json!({"uid":"a"}); 2],
        ] {
            assert!(ScanPlan::new(&ep, Edition::Domestic, None, now, || rows).is_err());
        }
        let cfg = proxy::ProxyConfig {
            domestic: ep,
            ..Default::default()
        };
        assert!(ScanPlan::from_saved(&cfg, Edition::Domestic, None, true).is_err());
    }

    #[tokio::test]
    async fn failed_or_partial_queries_leave_previous_snapshot_intact_and_probes_are_reused() {
        let dir = TestDir::new();
        let path = dir.0.join("snapshot.json");
        let plan = plan_for(&endpoint());
        let now = ts(2027, 1, 4, 12);
        commit_snapshot(&path, &plan, &plan, sample_ranks(now), now, now).unwrap();
        let previous = std::fs::read(&path).unwrap();
        for failed in [
            serde_json::json!({"ok": false, "error":"private-message", "resources":[]}),
            serde_json::json!({"ok":true}),
        ] {
            for fail_on in ["a", "b"] {
                let outcome = collect_ranks(&plan, None, |uid| {
                    let empty = serde_json::json!({"ok":true, "resources":[]});
                    let response = if uid == fail_on { &failed } else { &empty };
                    std::future::ready(rank_from_credit(
                        uid,
                        response,
                        now,
                        plan.deadline_end,
                        plan.threshold,
                    ))
                })
                .await
                .and_then(|ranks| commit_snapshot(&path, &plan, &plan, ranks, now, now));
                assert!(!outcome.unwrap_err().contains("private-message"));
                assert_eq!(std::fs::read(&path).unwrap(), previous);
            }
        }
        let empty = serde_json::json!({"ok":true, "resources":[]});
        let probe = rank_from_credit("a", &empty, now, plan.deadline_end, plan.threshold).unwrap();
        let ranks = collect_ranks(&plan, Some(probe), |uid| {
            assert_eq!(uid, "b");
            std::future::ready(rank_from_credit(
                uid,
                &empty,
                now,
                plan.deadline_end,
                plan.threshold,
            ))
        })
        .await
        .unwrap();
        assert!(
            commit_snapshot(&path, &plan, &plan, ranks, now, now)
                .unwrap()
                .ok
        );
        assert!(ExpiryPriorityState::load(&path, &plan, now)
            .unwrap()
            .priority_order()
            .is_none());
    }

    #[test]
    fn changed_inputs_and_storage_errors_never_report_a_successful_commit() {
        let dir = TestDir::new();
        let path = dir.0.join("snapshot.json");
        let ep = endpoint();
        let plan = plan_for(&ep);
        let now = ts(2027, 1, 4, 12);
        commit_snapshot(&path, &plan, &plan, sample_ranks(now), now, now).unwrap();
        let previous = std::fs::read(&path).unwrap();
        let mut changed = ep.clone();
        changed.expiry_priority.low_credit_threshold += 1.0;
        let mut restricted = ep.clone();
        restricted.accounts = vec!["b".into(), "a".into()];
        let mut dated = ep.clone();
        dated.expiry_priority.deadline = "2027-01-11".into();
        let mut fewer_accounts = plan_for(&ep);
        fewer_accounts.accounts.remove("b");
        for current in [
            plan_for(&changed),
            plan_for(&restricted),
            plan_for(&dated),
            fewer_accounts,
        ] {
            assert!(commit_snapshot(&path, &plan, &current, sample_ranks(now), now, now).is_err());
            assert!(ExpiryPriorityState::load(&path, &current, now).is_none());
        }
        let mut changed = ep.clone();
        changed.enabled = !ep.enabled;
        assert!(commit_snapshot(
            &path,
            &plan,
            &plan_for(&changed),
            sample_ranks(now),
            now,
            now
        )
        .is_err());
        assert!(commit_snapshot(&path, &plan, &plan, Vec::new(), now, now).is_err());
        assert!(commit_snapshot(
            &path,
            &plan,
            &plan,
            sample_ranks(now),
            now,
            now + SNAPSHOT_TTL_MS
        )
        .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), previous);
        let missing_parent = dir.0.join("missing").join("snapshot.json");
        assert!(
            commit_snapshot(&missing_parent, &plan, &plan, sample_ranks(now), now, now)
                .unwrap_err()
                .contains("保存失败")
        );
    }

    #[test]
    fn snapshot_uses_uid_and_recomputes_partial_bucket_order_at_read_time() {
        let dir = TestDir::new();
        let path = dir.0.join("snapshot.json");
        let plan = plan_for(&endpoint());
        let now = ts(2027, 1, 4, 12);
        let result = commit_snapshot(&path, &plan, &plan, sample_ranks(now), now, now).unwrap();
        assert_eq!(result.accounts[0].account_name, "display-name");
        assert_eq!(result.accounts[0].account_id, "a");
        let text = std::fs::read_to_string(&path).unwrap();
        for private in [
            "local-a",
            "display-name",
            "account_name",
            "mock-private-data",
            "access_token",
        ] {
            assert!(!text.contains(private));
        }
        let load = |ts| ExpiryPriorityState::load(&path, &plan, ts);
        assert_eq!(load(now).unwrap().priority_order().unwrap(), ["a", "b"]);
        let updated = load(now + 1).unwrap();
        assert_eq!(updated.accounts[1].total_expiring, 70.0);
        assert_eq!(updated.accounts[1].earliest_expire_at, Some(now + 3));
        assert_eq!(updated.priority_order().unwrap(), ["b", "a"]);
        assert_eq!(load(now + 2).unwrap().priority_order().unwrap(), ["a"]);
        assert!(load(now + 3).unwrap().priority_order().is_none());
        assert!(load(now - 1).is_none());
        assert!(load(now + SNAPSHOT_TTL_MS).is_none());
        let mut other = plan_for(&endpoint());
        other.edition = Edition::International;
        assert!(ExpiryPriorityState::load(&path, &other, now).is_none());
        let mut legacy: Value = serde_json::from_str(&text).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("low_credit_threshold");
        std::fs::write(&path, legacy.to_string()).unwrap();
        assert!(load(now).is_none());
    }

    #[test]
    fn background_reuses_valid_snapshot_then_rescans_at_ttl_even_without_a_current_uid() {
        let dir = TestDir::new();
        let path = dir.0.join("snapshot.json");
        let plan = plan_for(&endpoint());
        let now = ts(2027, 1, 4, 12);
        let ttl = now + SNAPSHOT_TTL_MS;
        let load = |ts| ExpiryPriorityState::load(&path, &plan, ts);
        let no_preview = || panic!("missing or stale snapshots require no activity check");
        assert_eq!(auto_check(load(now), no_preview), AutoCheck::FullScan);
        commit_snapshot(&path, &plan, &plan, sample_ranks(ttl), now, now).unwrap();
        assert_eq!(load(ttl - 1).unwrap().priority_order().unwrap(), ["a", "b"]);
        assert_eq!(auto_check(load(ttl - 1), || Value::Null), AutoCheck::Skip);
        assert_eq!(
            auto_check(load(ttl - 1), || serde_json::json!({"current_uid":"a"})),
            AutoCheck::Probe("a".into())
        );
        assert!(load(ttl).is_none());
        assert_eq!(auto_check(load(ttl), no_preview), AutoCheck::FullScan);
    }

    #[test]
    fn manual_and_background_scans_share_an_exclusive_lock_per_edition() {
        let dir = TestDir::new();
        let domestic = dir.0.join("state.domestic.json");
        let international = dir.0.join("state.international.json");
        let active = try_scan_lock(&domestic).unwrap();
        assert!(try_scan_lock(&domestic).is_err());
        assert!(try_scan_lock(&international).is_ok());
        drop(active);
        assert!(try_scan_lock(&domestic).is_ok());
    }

    #[test]
    fn auto_rescan_debounce_limits_repeated_scans_per_key() {
        let now = crate::modules::config::now_ms();
        let key = "test-debounce:expired";
        // 用独立 key 避免与真实运行态冲突
        assert!(auto_rescan_allowed(key, now));
        assert!(!auto_rescan_allowed(key, now + 1000));
        assert!(auto_rescan_allowed(
            key,
            now + AUTO_RESCAN_MIN_INTERVAL_MS + 1
        ));
    }
}
