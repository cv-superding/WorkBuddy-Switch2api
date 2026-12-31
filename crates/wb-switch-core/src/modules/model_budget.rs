//! Local rolling token budgets for requests observed by this proxy.
//!
//! This is an independent ledger, so clearing the ordinary proxy statistics
//! cannot reset a configured budget. It contains identifiers and counters only.
//! An upstream limit remains authoritative, and requests already in flight may
//! finish after a budget has been reached.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{config, edition::Edition};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const MAX_WINDOW_HOURS: u32 = 720;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const SCHEMA_VERSION: u32 = 1;
const LOCK_WAIT: Duration = Duration::from_millis(250);

fn default_window_hours() -> u32 {
    24
}

fn default_warn_percent() -> u8 {
    80
}

fn default_pause_percent() -> u8 {
    95
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelBudgetRule {
    pub model: String,
    pub limit_tokens: u64,
    #[serde(default = "default_window_hours")]
    pub window_hours: u32,
    #[serde(default = "default_warn_percent")]
    pub warn_percent: u8,
    #[serde(default = "default_pause_percent")]
    pub pause_percent: u8,
}

/// Normalize exact model IDs and reject budgets which cannot be evaluated safely.
pub fn validate_rules(rules: &mut Vec<ModelBudgetRule>) -> Result<(), String> {
    if rules.len() > 100 {
        return Err("模型预算规则最多 100 条".to_string());
    }
    let mut seen = HashSet::new();
    for rule in rules {
        rule.model = rule.model.trim().to_string();
        if rule.model.is_empty() {
            return Err("模型预算需要填写精确的模型 ID".to_string());
        }
        if !seen.insert(rule.model.clone()) {
            return Err(format!("模型预算规则重复：{}", rule.model));
        }
        if rule.limit_tokens == 0 || rule.limit_tokens > MAX_SAFE_INTEGER {
            return Err(format!(
                "模型 {} 的 Token 预算必须在 1–{} 之间",
                rule.model, MAX_SAFE_INTEGER
            ));
        }
        if !(1..=MAX_WINDOW_HOURS).contains(&rule.window_hours) {
            return Err(format!("模型 {} 的预算窗口必须在 1–720 小时之间", rule.model));
        }
        if rule.warn_percent == 0
            || rule.warn_percent > rule.pause_percent
            || rule.pause_percent > 100
        {
            return Err(format!(
                "模型 {} 的百分比必须满足 1 ≤ 提醒阈值 ≤ 暂停阈值 ≤ 100",
                rule.model
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bucket {
    edition: Edition,
    uid: String,
    model: String,
    minute_start: i64,
    tokens: u64,
    missing_usage_requests: u64,
}

impl Bucket {
    fn same_key(&self, other: &Self) -> bool {
        self.edition == other.edition
            && self.uid == other.uid
            && self.model == other.model
            && self.minute_start == other.minute_start
    }

    fn expires_at(&self, window_hours: u32) -> i64 {
        // Keep the whole minute until its end plus the window. This never
        // expires an observation early, including when the wall clock moves back.
        self.minute_start
            .saturating_add(MINUTE_MS)
            .saturating_add(i64::from(window_hours) * HOUR_MS)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    schema_version: u32,
    tracking_since: i64,
    buckets: Vec<Bucket>,
}

impl Ledger {
    fn empty(at_ms: i64) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            tracking_since: at_ms,
            buckets: Vec::new(),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err("模型预算账本版本不受支持".to_string());
        }
        validate_timestamp(self.tracking_since)?;
        let mut seen = HashSet::new();
        for bucket in &self.buckets {
            validate_identity(&bucket.uid, &bucket.model)?;
            validate_timestamp(bucket.minute_start)?;
            if bucket.minute_start % MINUTE_MS != 0 || bucket.model.trim() != bucket.model {
                return Err("模型预算账本包含无效的分钟桶".to_string());
            }
            if !seen.insert((
                bucket.edition,
                &bucket.uid,
                &bucket.model,
                bucket.minute_start,
            )) {
                return Err("模型预算账本包含重复的分钟桶".to_string());
            }
        }
        Ok(())
    }

    fn prune(&mut self, at_ms: i64) -> bool {
        let before = self.buckets.len();
        self.buckets
            .retain(|bucket| bucket.expires_at(MAX_WINDOW_HOURS) > at_ms);
        self.buckets.len() != before
    }

    fn add(&mut self, delta: &Bucket) {
        if delta.tokens == 0 && delta.missing_usage_requests == 0 {
            return;
        }
        if let Some(bucket) = self.buckets.iter_mut().find(|bucket| bucket.same_key(delta)) {
            // A saturated individual bucket still exceeds every valid budget.
            // Aggregate comparisons below use u128, preserving safe expiry order.
            bucket.tokens = bucket.tokens.saturating_add(delta.tokens);
            bucket.missing_usage_requests = bucket
                .missing_usage_requests
                .saturating_add(delta.missing_usage_requests);
        } else {
            self.buckets.push(delta.clone());
        }
    }

    fn sort(&mut self) {
        self.buckets.sort_by(|left, right| {
            (
                left.edition.key(),
                &left.uid,
                &left.model,
                left.minute_start,
            )
                .cmp(&(
                    right.edition.key(),
                    &right.uid,
                    &right.model,
                    right.minute_start,
                ))
        });
    }
}

#[derive(Default)]
struct Pending {
    since: Option<i64>,
    buckets: Vec<Bucket>,
}

impl Pending {
    fn add(&mut self, bucket: Bucket, at_ms: i64) {
        self.since = Some(self.since.map_or(at_ms, |since| since.min(at_ms)));
        if bucket.tokens == 0 && bucket.missing_usage_requests == 0 {
            return;
        }
        if let Some(existing) = self.buckets.iter_mut().find(|entry| entry.same_key(&bucket)) {
            existing.tokens = existing.tokens.saturating_add(bucket.tokens);
            existing.missing_usage_requests = existing
                .missing_usage_requests
                .saturating_add(bucket.missing_usage_requests);
        } else {
            self.buckets.push(bucket);
        }
    }

    fn apply(&self, ledger: &mut Ledger) {
        if let Some(since) = self.since {
            ledger.tracking_since = ledger.tracking_since.min(since);
        }
        for bucket in &self.buckets {
            ledger.add(bucket);
        }
    }
}

#[derive(Default)]
struct CachedStore {
    last_good: Option<Ledger>,
    pending: Pending,
}

fn stores() -> &'static Mutex<HashMap<PathBuf, CachedStore>> {
    static STORES: OnceLock<Mutex<HashMap<PathBuf, CachedStore>>> = OnceLock::new();
    STORES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ledger_path() -> PathBuf {
    config::store_dir().join("model_budget_usage.json")
}

fn validate_timestamp(at_ms: i64) -> Result<(), String> {
    if at_ms < 0 || at_ms as u64 > MAX_SAFE_INTEGER {
        return Err("模型预算时间戳无效".to_string());
    }
    Ok(())
}

fn validate_identity(uid: &str, model: &str) -> Result<(), String> {
    if uid.trim().is_empty() || model.trim().is_empty() {
        return Err("模型预算需要账号 UID 和精确的模型 ID".to_string());
    }
    Ok(())
}

/// Read only authoritative top-level counts. Cache and reasoning detail fields
/// are subsets of those counts and must never be added a second time.
fn reported_tokens(usage: Option<&Value>) -> Option<u64> {
    let usage = usage?.as_object()?;
    let mut counts = HashMap::new();
    for field in [
        "prompt_tokens",
        "completion_tokens",
        "input_tokens",
        "output_tokens",
    ] {
        if let Some(value) = usage.get(field) {
            counts.insert(field, value.as_u64()?);
        }
    }
    let pair = |first: &str, second: &str| -> Option<u64> {
        counts.get(first)?.checked_add(*counts.get(second)?)
    };
    if let Some(value) = usage.get("total_tokens") {
        let total = value.as_u64()?;
        for (first, second) in [
            ("prompt_tokens", "completion_tokens"),
            ("input_tokens", "output_tokens"),
        ] {
            let minimum = u128::from(*counts.get(first).unwrap_or(&0))
                + u128::from(*counts.get(second).unwrap_or(&0));
            if u128::from(total) < minimum {
                return None;
            }
        }
        return Some(total);
    }
    pair("prompt_tokens", "completion_tokens")
        .or_else(|| pair("input_tokens", "output_tokens"))
}

fn observation(
    edition: Edition,
    uid: &str,
    model: &str,
    usage: Option<&Value>,
    at_ms: i64,
) -> Result<Bucket, String> {
    validate_timestamp(at_ms)?;
    validate_identity(uid, model)?;
    let tokens = reported_tokens(usage);
    Ok(Bucket {
        edition,
        uid: uid.to_string(),
        model: model.trim().to_string(),
        minute_start: at_ms - at_ms % MINUTE_MS,
        tokens: tokens.unwrap_or(0),
        missing_usage_requests: u64::from(tokens.is_none()),
    })
}

fn acquire_file_lock(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|error| format!("无法打开模型预算账本锁：{error}"))?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => {
                return Err("模型预算账本正由另一进程更新，请稍后重试".to_string());
            }
            Err(TryLockError::Error(error)) => {
                return Err(format!("无法锁定模型预算账本：{error}"));
            }
        }
    }
}

struct Access {
    ledger: Option<Ledger>,
    error: Option<String>,
}

/// Read, merge and write under the same OS lock. The in-process mutex also
/// retains observations whose write failed, independently for each storage path.
fn access_with_writer(
    path: &Path,
    at_ms: i64,
    event: Option<Bucket>,
    write: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> Access {
    if let Err(error) = validate_timestamp(at_ms) {
        return Access { ledger: None, error: Some(error) };
    }
    let mut stores = match stores().lock() {
        Ok(stores) => stores,
        Err(_) => {
            return Access {
                ledger: None,
                error: Some("模型预算账本内存锁异常，已暂停预算模型的新请求".to_string()),
            };
        }
    };
    let cached = stores.entry(path.to_path_buf()).or_default();
    if let Some(event) = event {
        cached.pending.add(event, at_ms);
    }
    let result = transact(path, cached, at_ms, write);
    match result {
        Ok(ledger) => {
            cached.last_good = Some(ledger.clone());
            cached.pending = Pending::default();
            Access { ledger: Some(ledger), error: None }
        }
        Err(error) => {
            // A transient lock or read failure must not overwrite a known state.
            let mut preview = cached.last_good.clone().or_else(|| {
                cached.pending.since.map(Ledger::empty)
            });
            if let Some(ledger) = preview.as_mut() {
                cached.pending.apply(ledger);
                ledger.prune(at_ms);
            }
            Access { ledger: preview, error: Some(error) }
        }
    }
}

fn transact(
    path: &Path,
    cached: &mut CachedStore,
    at_ms: i64,
    write: impl FnOnce(&Path, &str) -> io::Result<()>,
) -> Result<Ledger, String> {
    let parent = path.parent().ok_or_else(|| "模型预算账本路径无效".to_string())?;
    fs::create_dir_all(parent).map_err(|error| format!("无法创建模型预算账本目录：{error}"))?;
    let _lock = acquire_file_lock(&path.with_extension("lock"))?;
    let (mut ledger, is_new) = match fs::read_to_string(path) {
        Ok(text) => {
            let ledger: Ledger = serde_json::from_str(&text)
                .map_err(|error| format!("模型预算账本损坏，已暂停预算模型的新请求：{error}"))?;
            ledger.validate()?;
            // Keep the most recent verified disk state even if the next write fails.
            cached.last_good = Some(ledger.clone());
            (ledger, false)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound && cached.last_good.is_none() => {
            (Ledger::empty(at_ms), true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err("模型预算账本意外丢失，已暂停预算模型的新请求".to_string());
        }
        Err(error) => return Err(format!("无法读取模型预算账本：{error}")),
    };
    cached.pending.apply(&mut ledger);
    let pruned = ledger.prune(at_ms);
    if is_new || pruned || cached.pending.since.is_some() {
        ledger.sort();
        let text = serde_json::to_string(&ledger)
            .map_err(|error| format!("无法序列化模型预算账本：{error}"))?;
        write(path, &text).map_err(|error| format!("无法保存模型预算账本：{error}"))?;
    }
    Ok(ledger)
}

fn access(path: &Path, at_ms: i64, event: Option<Bucket>) -> Access {
    access_with_writer(path, at_ms, event, config::atomic_write)
}

/// Record one response whose upstream request was actually forwarded.
/// Missing/malformed usage is an unknown observation, including an interrupted
/// stream whose final upstream usage was unavailable. Ordinary rejected requests
/// must not call this function.
pub fn record_usage(
    edition: Edition,
    uid: &str,
    model: &str,
    usage: Option<&Value>,
    at_ms: i64,
) -> Result<(), String> {
    let event = observation(edition, uid, model, usage, at_ms)?;
    let result = access(&ledger_path(), at_ms, Some(event));
    match result.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[derive(Default)]
struct Evaluation {
    used_tokens: u128,
    missing_usage_requests: u128,
    warning: bool,
    paused: bool,
    resume_at: Option<i64>,
}

fn at_threshold(tokens: u128, limit: u64, percent: u8) -> bool {
    tokens.saturating_mul(100) >= u128::from(limit) * u128::from(percent)
}

fn evaluate(
    ledger: Option<&Ledger>,
    edition: Edition,
    uid: &str,
    rule: &ModelBudgetRule,
    at_ms: i64,
) -> Evaluation {
    let Some(ledger) = ledger else { return Evaluation::default(); };
    let mut buckets: Vec<_> = ledger
        .buckets
        .iter()
        .filter(|bucket| {
            bucket.edition == edition
                && bucket.uid == uid
                && bucket.model == rule.model
                && bucket.expires_at(rule.window_hours) > at_ms
        })
        .collect();
    let used_tokens = buckets.iter().fold(0u128, |sum, bucket| {
        sum.saturating_add(u128::from(bucket.tokens))
    });
    let missing_usage_requests = buckets.iter().fold(0u128, |sum, bucket| {
        sum.saturating_add(u128::from(bucket.missing_usage_requests))
    });
    let paused = missing_usage_requests > 0
        || at_threshold(used_tokens, rule.limit_tokens, rule.pause_percent);
    let warning = paused || at_threshold(used_tokens, rule.limit_tokens, rule.warn_percent);
    let mut resume_at = None;
    if paused {
        buckets.sort_by_key(|bucket| bucket.expires_at(rule.window_hours));
        let mut remaining_tokens = used_tokens;
        let mut remaining_unknown = missing_usage_requests;
        let mut index = 0;
        while index < buckets.len() {
            let expires_at = buckets[index].expires_at(rule.window_hours);
            // All buckets sharing an expiry disappear together.
            while index < buckets.len() && buckets[index].expires_at(rule.window_hours) == expires_at {
                remaining_tokens = remaining_tokens.saturating_sub(u128::from(buckets[index].tokens));
                remaining_unknown = remaining_unknown
                    .saturating_sub(u128::from(buckets[index].missing_usage_requests));
                index += 1;
            }
            if remaining_unknown == 0
                && !at_threshold(remaining_tokens, rule.limit_tokens, rule.pause_percent)
            {
                resume_at = Some(expires_at);
                break;
            }
        }
    }
    Evaluation { used_tokens, missing_usage_requests, warning, paused, resume_at }
}

fn normalized_rule(model: &str, rule: &ModelBudgetRule) -> Result<ModelBudgetRule, String> {
    let mut rules = vec![rule.clone()];
    validate_rules(&mut rules)?;
    let rule = rules.remove(0);
    if rule.model != model.trim() {
        return Err("模型预算规则与请求模型不匹配".to_string());
    }
    Ok(rule)
}

fn decision_at(
    path: &Path,
    edition: Edition,
    uid: &str,
    model: &str,
    rule: &ModelBudgetRule,
    at_ms: i64,
) -> Result<Option<i64>, String> {
    validate_timestamp(at_ms)?;
    validate_identity(uid, model)?;
    let rule = normalized_rule(model, rule)?;
    let result = access(path, at_ms, None);
    if let Some(error) = result.error {
        return Err(error);
    }
    Ok(evaluate(result.ledger.as_ref(), edition, uid, &rule, at_ms).resume_at)
}

/// Return the first time the local budget becomes usable again. Storage errors
/// return Err, allowing callers to refuse a configured budget safely.
pub fn decision(
    edition: Edition,
    uid: &str,
    model: &str,
    rule: &ModelBudgetRule,
    at_ms: i64,
) -> Result<Option<i64>, String> {
    decision_at(&ledger_path(), edition, uid, model, rule, at_ms)
}

fn snapshot_from_access(
    edition: Edition,
    rules: &[ModelBudgetRule],
    uids: &[String],
    at_ms: i64,
    result: Access,
) -> Value {
    let mut normalized = rules.to_vec();
    let rule_error = validate_rules(&mut normalized).err();
    let uid_error = uids.iter().find_map(|uid| {
        if uid.trim().is_empty() { Some("模型预算包含空账号 UID".to_string()) } else { None }
    });
    let error = rule_error.or(uid_error).or(result.error);
    let mut seen_uids = HashSet::new();
    let mut entries = Vec::new();
    for uid in uids {
        if !seen_uids.insert(uid) { continue; }
        for rule in &normalized {
            let evaluation = evaluate(result.ledger.as_ref(), edition, uid, rule, at_ms);
            let percent = if rule.limit_tokens == 0 {
                0.0
            } else {
                evaluation.used_tokens as f64 / rule.limit_tokens as f64 * 100.0
            };
            entries.push(json!({
                "uid": uid,
                "model": rule.model,
                "usedTokens": evaluation.used_tokens.min(u128::from(u64::MAX)) as u64,
                "limitTokens": rule.limit_tokens,
                "windowHours": rule.window_hours,
                "warnPercent": rule.warn_percent,
                "pausePercent": rule.pause_percent,
                "percent": percent,
                "warning": evaluation.warning || error.is_some(),
                "paused": evaluation.paused || error.is_some(),
                "resumeAt": if error.is_some() { None } else { evaluation.resume_at },
                "missingUsageRequests": evaluation.missing_usage_requests.min(u128::from(u64::MAX)) as u64,
            }));
        }
    }
    json!({
        "edition": edition,
        "generatedAt": at_ms,
        "trackingSince": result.ledger.as_ref().map(|ledger| ledger.tracking_since),
        "error": error,
        "rules": normalized,
        "entries": entries,
    })
}

/// Include a zero-use row for every current account and configured model.
/// This snapshot describes this local proxy's observations, never an official
/// remaining quota or usage from other devices.
pub fn snapshot(
    edition: Edition,
    rules: &[ModelBudgetRule],
    uids: &[String],
    at_ms: i64,
) -> Value {
    snapshot_from_access(edition, rules, uids, at_ms, access(&ledger_path(), at_ms, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    const BASE: i64 = 1_800_000_000_000;

    struct TestDir { root: PathBuf }

    impl TestDir {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "wb-model-budget-test-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4().simple()
            ));
            fs::create_dir(&root).unwrap();
            Self { root }
        }

        fn path(&self) -> PathBuf { self.root.join("model_budget_usage.json") }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            if self.root.parent() == Some(std::env::temp_dir().as_path())
                && self.root.file_name().unwrap().to_string_lossy().starts_with("wb-model-budget-test-")
            {
                let _ = fs::remove_dir_all(&self.root);
            }
        }
    }

    fn rule(limit_tokens: u64) -> ModelBudgetRule {
        ModelBudgetRule {
            model: "model-a".to_string(),
            limit_tokens,
            window_hours: 24,
            warn_percent: 80,
            pause_percent: 95,
        }
    }

    fn record(path: &Path, edition: Edition, uid: &str, model: &str, usage: Option<Value>, at_ms: i64) {
        let event = observation(edition, uid, model, usage.as_ref(), at_ms).unwrap();
        let result = access(path, at_ms, Some(event));
        assert!(result.error.is_none(), "{:?}", result.error);
    }

    fn tokens(path: &Path, uid: &str, model: &str, count: u64, at_ms: i64) {
        record(path, Edition::Domestic, uid, model, Some(json!({"total_tokens": count})), at_ms);
    }

    fn snap(path: &Path, edition: Edition, rules: &[ModelBudgetRule], uids: &[&str], at_ms: i64) -> Value {
        snapshot_from_access(edition, rules, &uids.iter().map(|uid| uid.to_string()).collect::<Vec<_>>(), at_ms, access(path, at_ms, None))
    }

    fn decide(path: &Path, uid: &str, rule: &ModelBudgetRule, at_ms: i64) -> Result<Option<i64>, String> {
        decision_at(path, Edition::Domestic, uid, &rule.model, rule, at_ms)
    }

    #[test]
    fn serde_defaults_and_validation_preserve_exact_ids() {
        let parsed: ModelBudgetRule = serde_json::from_value(json!({
            "model": " Model-A ", "limit_tokens": 200_000_000u64
        })).unwrap();
        assert_eq!((parsed.window_hours, parsed.warn_percent, parsed.pause_percent), (24, 80, 95));
        let mut rules = vec![parsed, ModelBudgetRule { model: "model-a".into(), ..rule(100) }];
        validate_rules(&mut rules).unwrap();
        assert_eq!(rules[0].model, "Model-A");
        assert_eq!(rules[1].model, "model-a");
        rules.push(ModelBudgetRule { model: " Model-A".into(), ..rule(100) });
        assert!(validate_rules(&mut rules).is_err());
        for invalid in [
            ModelBudgetRule { model: " \t".into(), ..rule(100) },
            rule(0), rule(MAX_SAFE_INTEGER + 1),
            ModelBudgetRule { window_hours: 0, ..rule(100) },
            ModelBudgetRule { window_hours: 721, ..rule(100) },
            ModelBudgetRule { warn_percent: 0, ..rule(100) },
            ModelBudgetRule { warn_percent: 96, ..rule(100) },
            ModelBudgetRule { pause_percent: 101, ..rule(100) },
        ] { assert!(validate_rules(&mut vec![invalid]).is_err()); }
        assert!(validate_rules(&mut vec![rule(1); 101]).is_err());
        validate_rules(&mut vec![ModelBudgetRule { window_hours: 720, warn_percent: 100, pause_percent: 100, ..rule(MAX_SAFE_INTEGER) }]).unwrap();
    }

    #[test]
    fn reported_counts_do_not_double_count_cache_or_reasoning() {
        assert_eq!(reported_tokens(Some(&json!({
            "total_tokens": 30, "prompt_tokens": 20, "completion_tokens": 10,
            "prompt_tokens_details": {"cached_tokens": 18},
            "completion_tokens_details": {"reasoning_tokens": 7}
        }))), Some(30));
        assert_eq!(reported_tokens(Some(&json!({"prompt_tokens": 20, "completion_tokens": 10}))), Some(30));
        assert_eq!(reported_tokens(Some(&json!({"input_tokens": 20, "output_tokens": 10}))), Some(30));
        assert_eq!(reported_tokens(Some(&json!({"total_tokens": 0}))), Some(0));
        assert_eq!(reported_tokens(Some(&json!({"prompt_tokens": 0, "completion_tokens": 0}))), Some(0));
        for malformed in [
            Value::Null, json!({}), json!([]), json!({"prompt_tokens": 1}),
            json!({"total_tokens": -1}), json!({"total_tokens": "100"}),
            json!({"total_tokens": 1.5}), json!({"total_tokens": 0, "prompt_tokens": 1}),
            json!({"total_tokens": 20, "prompt_tokens": 20, "completion_tokens": 1}),
            json!({"total_tokens": 20, "completion_tokens": -1}),
            json!({"prompt_tokens": u64::MAX, "completion_tokens": 1}),
        ] { assert_eq!(reported_tokens(Some(&malformed)), None, "{malformed}"); }
        assert_eq!(reported_tokens(None), None);
    }

    #[test]
    fn warns_at_eighty_and_pauses_at_exactly_ninety_five_percent() {
        let dir = TestDir::new(); let path = dir.path(); let rule = rule(100);
        tokens(&path, "u1", "model-a", 79, BASE);
        assert_eq!(snap(&path, Edition::Domestic, &[rule.clone()], &["u1"], BASE)["entries"][0]["warning"], false);
        tokens(&path, "u1", "model-a", 1, BASE + 1);
        assert_eq!(snap(&path, Edition::Domestic, &[rule.clone()], &["u1"], BASE)["entries"][0]["warning"], true);
        tokens(&path, "u1", "model-a", 14, BASE + 2);
        assert_eq!(decide(&path, "u1", &rule, BASE + 2).unwrap(), None);
        tokens(&path, "u1", "model-a", 1, BASE + 3);
        let expiry = BASE + MINUTE_MS + 24 * HOUR_MS;
        assert_eq!(decide(&path, "u1", &rule, BASE + 3).unwrap(), Some(expiry));
        let state = snap(&path, Edition::Domestic, &[rule.clone()], &["u1"], BASE + 3);
        assert_eq!(state["entries"][0]["percent"], 95.0);
        assert_eq!(state["entries"][0]["paused"], true);
        assert_eq!(decide(&path, "u1", &rule, expiry - 1).unwrap(), Some(expiry));
        assert_eq!(decide(&path, "u1", &rule, expiry).unwrap(), None);
    }

    #[test]
    fn threshold_uses_exact_integer_comparison() {
        let dir = TestDir::new(); let path = dir.path(); let rule = rule(101);
        tokens(&path, "u1", "model-a", 95, BASE);
        assert_eq!(decide(&path, "u1", &rule, BASE).unwrap(), None);
        tokens(&path, "u1", "model-a", 1, BASE);
        assert!(decide(&path, "u1", &rule, BASE).unwrap().is_some());
    }

    #[test]
    fn resume_waits_until_enough_minutes_expire() {
        let dir = TestDir::new(); let path = dir.path();
        let rule = ModelBudgetRule { window_hours: 1, ..rule(100) };
        tokens(&path, "u1", "model-a", 10, BASE + 123);
        tokens(&path, "u1", "model-a", 50, BASE + MINUTE_MS + 456);
        tokens(&path, "u1", "model-a", 50, BASE + 2 * MINUTE_MS + 789);
        let resume = BASE + 2 * MINUTE_MS + HOUR_MS;
        assert_eq!(decide(&path, "u1", &rule, BASE + 3 * MINUTE_MS).unwrap(), Some(resume));
        assert_eq!(decide(&path, "u1", &rule, BASE + MINUTE_MS + HOUR_MS).unwrap(), Some(resume));
        assert_eq!(decide(&path, "u1", &rule, resume).unwrap(), None);
        assert_eq!(snap(&path, Edition::Domestic, &[rule], &["u1"], resume)["entries"][0]["usedTokens"], 50);
    }

    #[test]
    fn edition_account_and_model_have_independent_budgets() {
        let dir = TestDir::new(); let path = dir.path(); let rule = rule(100);
        tokens(&path, "u1", "model-a", 95, BASE);
        tokens(&path, "u2", "model-a", 5, BASE);
        tokens(&path, "u1", "model-b", 7, BASE);
        record(&path, Edition::International, "u1", "model-a", Some(json!({"total_tokens": 9})), BASE);
        let other = ModelBudgetRule { model: "model-b".into(), ..rule.clone() };
        let state = snap(&path, Edition::Domestic, &[rule.clone(), other], &["u1", "u2", "u3", "u3"], BASE);
        let entries = state["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 6);
        assert_eq!(entries[0]["usedTokens"], 95);
        assert_eq!(entries[1]["usedTokens"], 7);
        assert_eq!(entries[2]["usedTokens"], 5);
        assert_eq!(entries[3]["usedTokens"], 0);
        assert_eq!(entries[4]["usedTokens"], 0);
        assert_eq!(entries[0]["paused"], true);
        assert_eq!(entries[2]["paused"], false);
        assert_eq!(snap(&path, Edition::International, &[rule], &["u1"], BASE)["entries"][0]["usedTokens"], 9);
    }

    #[test]
    fn restart_reloads_independent_persisted_ledger() {
        let dir = TestDir::new(); let path = dir.path(); let rule = rule(100);
        tokens(&path, "u1", "model-a", 95, BASE);
        stores().lock().unwrap().remove(&path);
        let state = snap(&path, Edition::Domestic, &[rule.clone()], &["u1"], BASE + 5);
        assert_eq!(state["trackingSince"], BASE);
        assert_eq!(state["entries"][0]["usedTokens"], 95);
        assert!(decide(&path, "u1", &rule, BASE + 5).unwrap().is_some());
    }

    #[test]
    fn unknown_usage_is_visible_and_pauses_until_its_own_expiry() {
        let dir = TestDir::new(); let path = dir.path();
        let rule = ModelBudgetRule { window_hours: 1, ..rule(100) };
        record(&path, Edition::Domestic, "u1", "model-a", None, BASE);
        record(&path, Edition::Domestic, "u1", "model-a", Some(json!({"total_tokens": -7})), BASE + MINUTE_MS);
        let state = snap(&path, Edition::Domestic, &[rule.clone()], &["u1"], BASE + MINUTE_MS);
        assert_eq!(state["entries"][0]["usedTokens"], 0);
        assert_eq!(state["entries"][0]["missingUsageRequests"], 2);
        assert_eq!(state["entries"][0]["paused"], true);
        let resume = BASE + 2 * MINUTE_MS + HOUR_MS;
        assert_eq!(decide(&path, "u1", &rule, BASE + MINUTE_MS).unwrap(), Some(resume));
        assert_eq!(decide(&path, "u1", &rule, resume).unwrap(), None);
    }

    #[test]
    fn known_zero_does_not_pause_and_does_not_store_response_content() {
        let dir = TestDir::new(); let path = dir.path(); let rule = rule(100);
        record(&path, Edition::Domestic, "u1", "model-a", Some(json!({
            "total_tokens": 0, "access_token": "synthetic-secret-never-store",
            "messages": [{"content": "synthetic-conversation-never-store"}]
        })), BASE);
        assert_eq!(decide(&path, "u1", &rule, BASE).unwrap(), None);
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("synthetic-secret"));
        assert!(!text.contains("synthetic-conversation"));
        assert!(!text.contains("access_token"));
    }

    #[test]
    fn concurrent_responses_are_all_counted_once() {
        let dir = TestDir::new(); let path = dir.path(); let start = Arc::new(Barrier::new(9));
        let handles: Vec<_> = (0..8).map(|_| {
            let path = path.clone(); let start = start.clone();
            thread::spawn(move || {
                start.wait();
                for offset in 0..10 { tokens(&path, "u1", "model-a", 3, BASE + offset); }
            })
        }).collect();
        start.wait();
        for handle in handles { handle.join().unwrap(); }
        let state = snap(&path, Edition::Domestic, &[rule(1_000)], &["u1"], BASE + 10);
        assert_eq!(state["entries"][0]["usedTokens"], 240);
        stores().lock().unwrap().remove(&path);
        assert_eq!(snap(&path, Edition::Domestic, &[rule(1_000)], &["u1"], BASE + 10)["entries"][0]["usedTokens"], 240);
    }

    #[test]
    fn corrupt_ledger_fails_closed_without_overwriting_cached_usage() {
        let dir = TestDir::new(); let path = dir.path(); let rule = rule(100);
        tokens(&path, "u1", "model-a", 60, BASE);
        let good = fs::read_to_string(&path).unwrap();
        fs::write(&path, "{broken").unwrap();
        assert!(decide(&path, "u1", &rule, BASE).is_err());
        let state = snap(&path, Edition::Domestic, &[rule.clone()], &["u1"], BASE);
        assert!(state["error"].is_string());
        assert_eq!(state["entries"][0]["usedTokens"], 60);
        assert_eq!(state["entries"][0]["paused"], true);
        assert!(state["entries"][0]["resumeAt"].is_null());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{broken");
        fs::write(&path, good).unwrap();
        assert_eq!(decide(&path, "u1", &rule, BASE).unwrap(), None);
    }

    #[test]
    fn failed_write_keeps_pending_deltas_and_error_until_recovery() {
        let dir = TestDir::new(); let path = dir.path(); let rule = rule(100);
        tokens(&path, "u1", "model-a", 60, BASE);
        for count in [10, 20] {
            let event = observation(Edition::Domestic, "u1", "model-a", Some(&json!({"total_tokens": count})), BASE + 1).unwrap();
            let result = access_with_writer(&path, BASE + 1, Some(event), |_, _| Err(io::Error::other("synthetic disk full")));
            assert!(result.error.as_deref().unwrap().contains("synthetic disk full"));
            let state = snapshot_from_access(Edition::Domestic, &[rule.clone()], &["u1".into()], BASE + 1, result);
            assert_eq!(state["entries"][0]["paused"], true);
        }
        let state = snap(&path, Edition::Domestic, &[rule], &["u1"], BASE + 2);
        assert!(state["error"].is_null());
        assert_eq!(state["entries"][0]["usedTokens"], 90);
        stores().lock().unwrap().remove(&path);
        assert_eq!(snap(&path, Edition::Domestic, &[self::rule(100)], &["u1"], BASE + 2)["entries"][0]["usedTokens"], 90);
    }

    #[test]
    fn directory_failure_retains_usage_and_is_isolated_from_other_paths() {
        let dir = TestDir::new(); let blocked = dir.root.join("blocked");
        fs::write(&blocked, "synthetic file blocks directory").unwrap();
        let path = blocked.join("model_budget_usage.json");
        let event = observation(Edition::Domestic, "u1", "model-a", Some(&json!({"total_tokens": 50})), BASE).unwrap();
        assert!(access(&path, BASE, Some(event)).error.is_some());
        let state = snap(&path, Edition::Domestic, &[rule(100)], &["u1"], BASE);
        assert!(state["error"].is_string());
        assert_eq!(state["entries"][0]["usedTokens"], 50);
        assert_eq!(state["entries"][0]["paused"], true);
        let other = dir.path();
        tokens(&other, "u1", "model-a", 3, BASE);
        assert_eq!(snap(&other, Edition::Domestic, &[rule(100)], &["u1"], BASE)["entries"][0]["usedTokens"], 3);
        fs::remove_file(&blocked).unwrap();
        fs::create_dir(&blocked).unwrap();
        assert_eq!(snap(&path, Edition::Domestic, &[rule(100)], &["u1"], BASE)["entries"][0]["usedTokens"], 50);
    }

    #[test]
    fn lock_contention_preserves_cached_and_pending_counts() {
        let dir = TestDir::new(); let path = dir.path();
        tokens(&path, "u1", "model-a", 10, BASE);
        let lock = acquire_file_lock(&path.with_extension("lock")).unwrap();
        let event = observation(Edition::Domestic, "u1", "model-a", Some(&json!({"total_tokens": 7})), BASE).unwrap();
        let result = access(&path, BASE, Some(event));
        assert!(result.error.is_some());
        assert_eq!(evaluate(result.ledger.as_ref(), Edition::Domestic, "u1", &rule(100), BASE).used_tokens, 17);
        drop(lock);
        assert_eq!(snap(&path, Edition::Domestic, &[rule(100)], &["u1"], BASE)["entries"][0]["usedTokens"], 17);
    }

    #[test]
    fn missing_previously_verified_file_is_not_silently_reset() {
        let dir = TestDir::new(); let path = dir.path();
        tokens(&path, "u1", "model-a", 10, BASE);
        fs::remove_file(&path).unwrap();
        assert!(decide(&path, "u1", &rule(100), BASE).is_err());
        assert!(!path.exists());
        let state = snap(&path, Edition::Domestic, &[rule(100)], &["u1"], BASE);
        assert_eq!(state["entries"][0]["usedTokens"], 10);
        assert_eq!(state["entries"][0]["paused"], true);
    }

    #[test]
    fn bad_persisted_fields_and_duplicate_buckets_fail_closed() {
        let dir = TestDir::new(); let path = dir.path();
        tokens(&path, "u1", "model-a", 10, BASE);
        let good: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        for field in ["schema_version", "tracking_since"] {
            let mut bad = good.clone(); bad[field] = json!(-1);
            fs::write(&path, serde_json::to_string(&bad).unwrap()).unwrap();
            assert!(decide(&path, "u1", &rule(100), BASE).is_err());
        }
        let mut bad = good.clone(); bad["buckets"][0]["tokens"] = json!(-10);
        fs::write(&path, serde_json::to_string(&bad).unwrap()).unwrap();
        assert!(decide(&path, "u1", &rule(100), BASE).is_err());
        let mut duplicate = good.clone();
        duplicate["buckets"].as_array_mut().unwrap().push(good["buckets"][0].clone());
        fs::write(&path, serde_json::to_string(&duplicate).unwrap()).unwrap();
        assert!(decide(&path, "u1", &rule(100), BASE).is_err());
    }

    #[test]
    fn maximum_retention_is_conservative_and_accepts_future_bucket_end() {
        let dir = TestDir::new(); let path = dir.path();
        tokens(&path, "u1", "model-a", 5, BASE + 1);
        let rule = ModelBudgetRule { window_hours: MAX_WINDOW_HOURS, ..rule(100) };
        assert!(decide(&path, "u1", &rule, BASE + 1).is_ok());
        let expiry = BASE + MINUTE_MS + i64::from(MAX_WINDOW_HOURS) * HOUR_MS;
        assert_eq!(snap(&path, Edition::Domestic, &[rule.clone()], &["u1"], expiry - 1)["entries"][0]["usedTokens"], 5);
        assert_eq!(snap(&path, Edition::Domestic, &[rule], &["u1"], expiry)["entries"][0]["usedTokens"], 0);
        let ledger: Ledger = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(ledger.buckets.is_empty());
        assert_eq!(ledger.tracking_since, BASE + 1);
    }

    #[test]
    fn invalid_rules_and_timestamps_are_explicit_errors() {
        let dir = TestDir::new(); let path = dir.path();
        assert!(decide(&path, "u1", &rule(0), BASE).is_err());
        assert!(decide(&path, "u1", &rule(100), -1).is_err());
        assert!(decision_at(&path, Edition::Domestic, "u1", "model-b", &rule(100), BASE).is_err());
        assert!(observation(Edition::Domestic, "u1", "model-a", None, -1).is_err());
        assert!(observation(Edition::Domestic, "", "model-a", None, BASE).is_err());
        assert!(!path.exists());
        let state = snap(&path, Edition::Domestic, &[rule(0)], &["u1"], BASE);
        assert!(state["error"].is_string());
        assert_eq!(state["entries"][0]["paused"], true);
        let state = snap(&path, Edition::Domestic, &[rule(100)], &["u1"], -1);
        assert!(state["error"].is_string());
        assert!(state["trackingSince"].is_null());
    }
}
