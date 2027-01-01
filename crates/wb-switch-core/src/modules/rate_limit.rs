//! 模型限额提示解析与归属。
//!
//! 从 FinalStop hook 捕获的 429 事件中解析“模型 + 恢复时间”；缺少身份字段的旧事件
//! 通过官方 `/v2/chat/rate-limit/progress` 的 `reset_at` 反查归属账号，命中唯一账号时
//! 才写入 UID 与版本，避免按当前登录账号猜测。

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use chrono::{FixedOffset, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{account, config, credits, edition::Edition, proxy};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitEntry {
    pub model: String,
    /// 兼容旧缓存中的 `reset_at`，新缓存使用 `resetAt`。
    #[serde(alias = "reset_at")]
    pub reset_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    /// 由同时存在的 UID 与合法版本推导，不从缓存里的布尔值单独信任。
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    last_event_at: i64,
    #[serde(default)]
    events: Vec<RateLimitEntry>,
}

fn state_path() -> PathBuf {
    config::home_dir()
        .join(".wb-switch")
        .join("rate_limit_state.json")
}

fn events_path() -> PathBuf {
    config::home_dir()
        .join(".wb-switch")
        .join("hook-events.jsonl")
}

fn scan_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Serialize the read/scan/write cycle across processes as well as in-process threads.
/// If a platform does not support advisory file locks, the process mutex still protects
/// concurrent callers and the scan continues without discarding any records.
fn acquire_scan_file_lock(state_file: &Path) -> Option<std::fs::File> {
    let lock_file = state_file.with_extension("lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(lock_file)
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

fn parse_reset(text: &str) -> Option<i64> {
    let seg = text.trim_start();
    // 先按字节检查 19 个 ASCII 位置再切片，避免非 ASCII 恢复时间落在多字节字符中间导致 panic。
    let head = seg.as_bytes().get(..19)?;
    if head[4] != b'-'
        || head[7] != b'-'
        || head[10] != b' '
        || head[13] != b':'
        || head[16] != b':'
    {
        return None;
    }
    if !head
        .iter()
        .all(|c| c.is_ascii_digit() || *c == b'-' || *c == b' ' || *c == b':')
    {
        return None;
    }
    let seg = std::str::from_utf8(head).ok()?;
    let naive = NaiveDateTime::parse_from_str(seg, "%Y-%m-%d %H:%M:%S").ok()?;
    let tz = FixedOffset::east_opt(8 * 3600)?;
    tz.from_local_datetime(&naive)
        .single()
        .map(|dt| dt.timestamp_millis())
}

fn explicit_string(value: &Value, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        let text = value.get(*name)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    })
}

impl RateLimitEntry {
    /// 身份必须来自事件本身。旧记录中的 `confirmed=true` 也不能替代 UID 和版本。
    fn normalize(&mut self) -> bool {
        let before = self.clone();
        self.model = self.model.trim().to_string();
        self.uid = self
            .uid
            .take()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.edition = self
            .edition
            .take()
            .map(|value| value.trim().to_string())
            .filter(|value| matches!(value.as_str(), "domestic" | "international"));
        self.confirmed = self.uid.is_some() && self.edition.is_some();
        *self != before
    }

    fn same_source(&self, other: &Self) -> bool {
        self.model == other.model
            && self.confirmed == other.confirmed
            && self.uid == other.uid
            && self.edition == other.edition
    }
}

fn parse_line(line: &str) -> Option<RateLimitEntry> {
    let value: Value = serde_json::from_str(line).ok()?;
    let message = value.get("last_assistant_message")?.as_str()?;
    if !message.starts_with("429 ") || !message.contains("超出频率限制") {
        return None;
    }
    let rest = message.split_once("将在")?.1;
    let clock = rest.split_once("重置")?.0.trim();
    let reset_at = parse_reset(clock)?;
    let model = value.get("model")?.as_str()?.trim();
    if model.is_empty() {
        return None;
    }

    // 只接受事件顶层明确写出的身份。当前账号、账号列表和模型名称都不作为归属依据。
    let uid = explicit_string(&value, &["uid", "accountUid", "account_uid"]);
    let edition = explicit_string(&value, &["edition", "clientEdition", "client_edition"]);
    let mut entry = RateLimitEntry {
        model: model.to_string(),
        reset_at,
        uid,
        edition,
        confirmed: false,
    };
    entry.normalize();
    Some(entry)
}

fn normalize_state(state: &mut State) -> bool {
    let mut dirty = false;
    for event in &mut state.events {
        dirty |= event.normalize();
    }
    dirty
}

fn upsert(events: &mut Vec<RateLimitEntry>, entry: RateLimitEntry) {
    events.retain(|existing| !existing.same_source(&entry));
    events.push(entry);
}

fn load_state(path: &Path) -> (State, bool) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (State::default(), false);
    };
    match serde_json::from_str::<State>(&text) {
        Ok(mut state) => {
            let dirty = normalize_state(&mut state);
            (state, dirty)
        }
        Err(_) => (State::default(), true),
    }
}

fn scan_events(path: &Path, state: &mut State) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let mut dirty = false;
    if meta.len() < state.offset {
        state.offset = 0;
        state.events.clear();
        dirty = true;
    }
    if meta.len() <= state.offset {
        return dirty;
    }

    let Ok(file) = std::fs::File::open(path) else {
        return dirty;
    };
    let mut reader = std::io::BufReader::new(file);
    if std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(state.offset)).is_err() {
        return dirty;
    }

    let mut position = state.offset;
    loop {
        let mut bytes = Vec::new();
        let Ok(read) = std::io::BufRead::read_until(&mut reader, b'\n', &mut bytes) else {
            break;
        };
        if read == 0 {
            break;
        }
        // JSONL 写入可能只完成了半行。没有换行时不推进 offset，等下一次轮询读到完整行。
        if !bytes.ends_with(b"\n") {
            break;
        }
        let Some(next) = position.checked_add(read as u64) else {
            break;
        };
        position = next;
        dirty = true;
        let line = String::from_utf8_lossy(&bytes);
        if let Some(entry) = parse_line(line.trim_end()) {
            state.last_event_at = entry.reset_at;
            upsert(&mut state.events, entry);
        }
    }
    state.offset = position;
    dirty
}

fn active_limits_at(state_file: &Path, events_file: &Path, now: i64) -> Vec<RateLimitEntry> {
    let _guard = scan_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _file_guard = acquire_scan_file_lock(state_file);
    let (mut state, mut dirty) = load_state(state_file);
    dirty |= scan_events(events_file, &mut state);

    let before = state.events.len();
    state.events.retain(|entry| entry.reset_at > now);
    dirty |= state.events.len() != before;
    if dirty {
        if let Ok(text) = serde_json::to_string_pretty(&state) {
            let _ = config::atomic_write(state_file, &text);
        }
    }

    state.events.sort_by(|left, right| {
        left.reset_at
            .cmp(&right.reset_at)
            .then_with(|| left.model.cmp(&right.model))
            .then_with(|| left.edition.cmp(&right.edition))
            .then_with(|| left.uid.cmp(&right.uid))
    });
    state.events
}

const PROGRESS_PATH: &str = "/v2/chat/rate-limit/progress";
const PROBE_TTL: Duration = Duration::from_secs(60);
const RESET_TOLERANCE_MS: i64 = 5_000;

#[derive(Debug, Clone)]
struct ProgressQuota {
    model: String,
    status: String,
    percent: Option<i64>,
    reset_at_ms: i64,
    shared_models: Vec<String>,
}

fn account_edition(acc: &Value) -> Option<Edition> {
    match acc.get("edition").and_then(Value::as_str).map(str::trim) {
        Some("domestic") => Some(Edition::Domestic),
        Some("international") => Some(Edition::International),
        _ => None,
    }
}

fn parse_progress_models(response: &Value) -> Vec<ProgressQuota> {
    let Some(models) = response.pointer("/data/models").and_then(Value::as_array) else {
        return Vec::new();
    };
    models
        .iter()
        .filter_map(|item| {
            let model = item.get("model")?.as_str()?.trim();
            let reset_secs = item.get("reset_at")?.as_i64().unwrap_or(0).max(0);
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("normal")
                .trim()
                .to_string();
            let percent = item.get("percent").and_then(Value::as_i64);
            let shared_models = item
                .get("shared_models")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            (!model.is_empty()).then(|| ProgressQuota {
                model: model.to_string(),
                status,
                percent,
                reset_at_ms: reset_secs.saturating_mul(1000),
                shared_models,
            })
        })
        .collect()
}

// 官方 percent 为已用比例，界面展示剩余比例
fn remain_percent(quota: &ProgressQuota) -> i64 {
    if quota.status.eq_ignore_ascii_case("normal") {
        (100 - quota.percent.unwrap_or(0).clamp(0, 100)).max(0)
    } else {
        0
    }
}

fn attribute_unconfirmed(
    events: &[RateLimitEntry],
    snapshots: &[(String, Edition, Vec<ProgressQuota>)],
) -> Vec<RateLimitEntry> {
    events
        .iter()
        .map(|entry| {
            if entry.confirmed {
                return entry.clone();
            }
            let mut matched: Vec<(String, Edition)> = Vec::new();
            for (uid, edition, quotas) in snapshots {
                let hit = quotas.iter().any(|quota| {
                    quota.reset_at_ms > 0
                        && quota.model.eq_ignore_ascii_case(&entry.model)
                        && (quota.reset_at_ms - entry.reset_at).abs() <= RESET_TOLERANCE_MS
                });
                if hit {
                    let key = (uid.clone(), *edition);
                    if !matched.contains(&key) {
                        matched.push(key);
                    }
                }
            }
            if matched.len() != 1 {
                return entry.clone();
            }
            let (uid, edition) = matched.remove(0);
            let mut updated = entry.clone();
            updated.uid = Some(uid);
            updated.edition = Some(edition.key().to_string());
            updated.confirmed = true;
            updated
        })
        .collect()
}

fn apply_confirmed_ownership(state_file: &Path, resolved: &[RateLimitEntry]) {
    let _guard = scan_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _file_guard = acquire_scan_file_lock(state_file);
    let (mut state, _) = load_state(state_file);
    let mut dirty = false;
    for item in resolved {
        if !item.confirmed {
            continue;
        }
        for existing in &mut state.events {
            if !existing.confirmed
                && existing.model == item.model
                && existing.reset_at == item.reset_at
                && existing.uid.is_none()
                && existing.edition.is_none()
            {
                existing.uid = item.uid.clone();
                existing.edition = item.edition.clone();
                existing.confirmed = true;
                dirty = true;
            }
        }
    }
    if dirty {
        if let Ok(text) = serde_json::to_string_pretty(&state) {
            let _ = config::atomic_write(state_file, &text);
        }
    }
}

fn probe_gate() -> bool {
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|error| error.into_inner());
    let now = Instant::now();
    if guard.map_or(true, |last| now.duration_since(last) >= PROBE_TTL) {
        *guard = Some(now);
        true
    } else {
        false
    }
}

async fn fetch_progress_snapshots(
    models: &[String],
) -> Vec<(String, Edition, Vec<ProgressQuota>)> {
    let tasks = account::load_accounts().into_iter().filter_map(|acc| {
        let edition = account_edition(&acc)?;
        if acc.get("access_token").and_then(Value::as_str).is_none() {
            return None;
        }
        let uid = acc
            .get("uid")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| acc.get("id").and_then(Value::as_str))
            .map(str::to_string)?;
        let body = json!({ "models": models });
        Some(async move {
            let url = format!("{}{PROGRESS_PATH}", progress_host(edition));
            let response = credits::authenticated_post(&acc, &url, body).await;
            let quotas = parse_progress_models(&response);
            (!quotas.is_empty()).then_some((uid, edition, quotas))
        })
    });
    futures::future::join_all(tasks)
        .await
        .into_iter()
        .flatten()
        .collect()
}

fn progress_host(edition: Edition) -> &'static str {
    match edition {
        Edition::Domestic => "https://www.workbuddy.cn",
        Edition::International => "https://www.workbuddy.ai",
    }
}

/// 增量扫描 hook-events.jsonl，并通过官方进度接口补全旧事件的账号归属。
///
/// 确认归属的条目按 `uid + edition + model` 独立保留，不会因切换账号而丢失或串号。
/// 只有官方进度里 `reset_at` 唯一匹配的账号才会被写入，否则仍保持未确认。
pub async fn active_limits() -> Vec<RateLimitEntry> {
    let state_file = state_path();
    let events = active_limits_at(
        &state_file,
        &events_path(),
        chrono::Utc::now().timestamp_millis(),
    );
    let mut models: Vec<String> = events
        .iter()
        .filter(|entry| !entry.confirmed)
        .map(|entry| entry.model.clone())
        .collect();
    if models.is_empty() || !probe_gate() {
        return events;
    }
    models.sort();
    models.dedup();
    let snapshots = fetch_progress_snapshots(&models).await;
    let resolved = attribute_unconfirmed(&events, &snapshots);
    apply_confirmed_ownership(&state_file, &resolved);
    active_limits_at(
        &state_file,
        &events_path(),
        chrono::Utc::now().timestamp_millis(),
    )
}

const PROGRESS_BATCH_SIZE: usize = 20;

fn quota_cache() -> &'static Mutex<Option<(Instant, Value)>> {
    static CACHE: OnceLock<Mutex<Option<(Instant, Value)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// 免费模型候选：优先取目录里标记为免费的模型，兜底并入历史限额模型。
/// 官方进度接口会忽略该账号没有额度的模型，所以候选宽一点也不会污染结果。
async fn free_model_candidates() -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    if let Ok(catalog) = proxy::fetch_models(None).await {
        for edition in catalog["editions"].as_array().into_iter().flatten() {
            if let Some(meta) = edition["modelsMeta"].as_object() {
                for (id, item) in meta {
                    if item["free"].as_bool() == Some(true) {
                        models.push(id.clone());
                    }
                }
            }
        }
        if models.is_empty() {
            for id in catalog["models"].as_array().into_iter().flatten() {
                if let Some(id) = id.as_str() {
                    models.push(id.to_string());
                }
            }
        }
    }
    let (state, _) = load_state(&state_path());
    for entry in &state.events {
        models.push(entry.model.clone());
    }
    models.sort();
    models.dedup();
    models
}

/// 官方免费额度快照：逐账号查 `/v2/chat/rate-limit/progress`，不估算。
/// 结果缓存 60 秒，`force = true` 用于页面手动刷新。
pub async fn free_quota_report(force: bool) -> Value {
    if !force {
        let guard = quota_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, cached)) = guard.as_ref() {
            if at.elapsed() < PROBE_TTL {
                return cached.clone();
            }
        }
    }
    let models = free_model_candidates().await;
    let batches: Vec<Vec<String>> = models
        .chunks(PROGRESS_BATCH_SIZE)
        .map(|chunk| chunk.to_vec())
        .collect();
    let accounts = account::load_accounts();
    let tasks = accounts.into_iter().filter_map(|acc| {
        let edition = account_edition(&acc)?;
        let uid = acc
            .get("uid")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .or_else(|| acc.get("id").and_then(Value::as_str))
            .map(str::to_string)?;
        let name = account::account_display_name(&acc);
        let note = acc
            .get("note")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_default();
        let url = format!("{}{PROGRESS_PATH}", progress_host(edition));
        let batches = batches.clone();
        let acc = acc.clone();
        Some(async move {
            let mut quotas: Vec<ProgressQuota> = Vec::new();
            let calls = batches.iter().map(|batch| {
                let body = json!({ "models": batch });
                credits::authenticated_post(&acc, &url, body)
            });
            for response in futures::future::join_all(calls).await {
                quotas.extend(parse_progress_models(&response));
            }
            quotas.sort_by(|a, b| a.model.cmp(&b.model));
            let visible: Vec<Value> = quotas
                .into_iter()
                .filter(|q| {
                    q.reset_at_ms > 0
                        || q.percent.unwrap_or(0) > 0
                        || !q.status.eq_ignore_ascii_case("normal")
                })
                .map(|q| {
                    json!({
                        "model": q.model,
                        "status": q.status,
                        "percent": remain_percent(&q),
                        "resetAt": q.reset_at_ms,
                        "sharedModels": q.shared_models,
                    })
                })
                .collect();
            json!({
                "uid": uid,
                "edition": edition.key(),
                "name": name,
                "note": note,
                "quotas": visible,
            })
        })
    });
    let mut list: Vec<Value> = futures::future::join_all(tasks)
        .await
        .into_iter()
        .filter(|acc| !acc["quotas"].as_array().map_or(false, Vec::is_empty))
        .collect();
    list.sort_by(|a, b| {
        a["edition"]
            .as_str()
            .cmp(&b["edition"].as_str())
            .then_with(|| a["uid"].as_str().cmp(&b["uid"].as_str()))
    });
    let report = json!({
        "updatedAt": chrono::Utc::now().timestamp_millis(),
        "accounts": list,
    });
    if !models.is_empty() {
        let mut guard = quota_cache().lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some((Instant::now(), report.clone()));
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::{
            atomic::{AtomicU64, Ordering},
            Arc, Barrier,
        },
        thread,
    };

    const RESET_AT_MS: i64 = 1_798_252_200_000;
    const BEFORE_RESET: i64 = 1_798_000_000_000;
    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "wb-switch-rate-limit-{name}-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create isolated temp directory");
            Self(path)
        }

        fn state(&self) -> PathBuf {
            self.0.join("rate_limit_state.json")
        }

        fn events(&self) -> PathBuf {
            self.0.join("hook-events.jsonl")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn event(model: &str, identity: &str) -> String {
        format!(
            r#"{{{}"model":"{model}","last_assistant_message":"429 模型 {model} 超出频率限制，将在 2026-12-26 10:30:00 重置，请稍后重试"}}"#,
            identity
        )
    }

    #[test]
    fn parses_429_event_with_china_reset_time() {
        let line = event("hy4-pro", "");
        let entry = parse_line(&line).expect("should parse the reset time");
        assert_eq!(entry.model, "hy4-pro");
        assert_eq!(entry.reset_at, RESET_AT_MS);
        assert!(!entry.confirmed);
        assert_eq!(entry.uid, None);
        assert_eq!(entry.edition, None);
    }

    #[test]
    fn ignores_unrelated_or_malformed_events_without_panicking() {
        for line in [
            r#"{"model":"hy4-pro","last_assistant_message":"401 登录已失效"}"#,
            r#"{"model":"hy4-pro","last_assistant_message":"429 模型 hy4-pro 超出频率限制，将在 未知时刻 重置"}"#,
            r#"{"model":"hy4-pro","last_assistant_message":"429 模型 hy4-pro 超出频率限制，将在 二〇二六年十二月二十六日 重置"}"#,
            r#"{"last_assistant_message":"429 模型 hy4-pro 超出频率限制，将在 2026-12-26 10:30:00 重置"}"#,
            "not json",
        ] {
            assert!(parse_line(line).is_none(), "line: {line}");
        }
    }

    #[test]
    fn requires_explicit_identity_and_keeps_domestic_and_international_separate() {
        let attributed = event(
            "hy4-pro",
            r#""uid":"same-uid","account_uid":"ignored","edition":"domestic","clientEdition":"international","#,
        );
        let entry = parse_line(&attributed).expect("attributed event");
        assert!(entry.confirmed);
        assert_eq!(entry.uid.as_deref(), Some("same-uid"));
        assert_eq!(entry.edition.as_deref(), Some("domestic"));

        let temp = TempDir::new("editions");
        let lines = [
            event("hy4-pro", r#""uid":"same-uid","edition":"domestic","#),
            event("hy4-pro", r#""uid":"same-uid","edition":"international","#),
            event("hy4-pro", r#""uid":"other-uid","edition":"domestic","#),
            event("hy4-pro", ""),
        ];
        fs::write(temp.events(), lines.join("\n") + "\n").unwrap();
        let active = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(active.len(), 4);
        assert_eq!(active.iter().filter(|entry| entry.confirmed).count(), 3);
        assert!(active.iter().any(|entry| {
            entry.uid.as_deref() == Some("same-uid")
                && entry.edition.as_deref() == Some("international")
        }));
        assert!(active.iter().any(|entry| !entry.confirmed));

        // 第二次轮询不会因已读 offset 丢掉任何归属条目。
        let again = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(again, active);
    }

    #[test]
    fn legacy_cached_record_stays_unconfirmed_and_cannot_claim_an_account() {
        let temp = TempDir::new("legacy-cache");
        let legacy = serde_json::json!({
            "offset": 0,
            "events": [{
                "model": "legacy-model",
                "reset_at": RESET_AT_MS,
                "confirmed": true
            }]
        });
        fs::write(temp.state(), serde_json::to_string(&legacy).unwrap()).unwrap();

        let active = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(active.len(), 1);
        assert!(!active[0].confirmed);
        assert_eq!(active[0].uid, None);
        assert_eq!(active[0].edition, None);
    }

    #[test]
    fn serialized_entries_use_the_frontend_contract() {
        let entry = RateLimitEntry {
            model: "model".to_string(),
            reset_at: RESET_AT_MS,
            uid: Some("uid".to_string()),
            edition: Some("international".to_string()),
            confirmed: true,
        };
        let json = serde_json::to_value(entry).unwrap();
        assert_eq!(json["resetAt"], RESET_AT_MS);
        assert_eq!(json["uid"], "uid");
        assert_eq!(json["edition"], "international");
        assert_eq!(json["confirmed"], true);
        assert!(json.get("reset_at").is_none());
    }

    #[test]
    fn partial_jsonl_line_does_not_advance_offset_until_complete() {
        let temp = TempDir::new("partial");
        let first = event("first-model", r#""uid":"u1","edition":"domestic","#) + "\n";
        let second = event("second-model", r#""uid":"u2","edition":"domestic","#);
        let split = second
            .char_indices()
            .map(|(index, _)| index)
            .min_by_key(|index| index.abs_diff(second.len() / 2))
            .unwrap();
        fs::write(temp.events(), format!("{first}{}", &second[..split])).unwrap();

        let active = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(active.len(), 1);
        let cached: State =
            serde_json::from_str(&fs::read_to_string(temp.state()).unwrap()).unwrap();
        assert_eq!(cached.offset, first.len() as u64);

        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .open(temp.events())
            .unwrap()
            .write_all(format!("{}\n", &second[split..]).as_bytes())
            .unwrap();
        let completed = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(completed.len(), 2);
    }

    #[test]
    fn expired_entries_are_removed_but_live_entries_survive_switches() {
        let temp = TempDir::new("expiry");
        let lines = [
            event("kept", r#""uid":"first","edition":"domestic","#),
            event("also-kept", r#""uid":"second","edition":"domestic","#),
        ];
        fs::write(temp.events(), lines.join("\n") + "\n").unwrap();
        let live = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(live.len(), 2);
        let expired = active_limits_at(&temp.state(), &temp.events(), RESET_AT_MS + 1);
        assert!(expired.is_empty());
    }

    #[test]
    fn concurrent_polls_share_one_consistent_state() {
        let temp = TempDir::new("concurrent");
        let lines: Vec<String> = (0..12)
            .map(|index| {
                event(
                    &format!("model-{index}"),
                    &format!(r#""uid":"user-{index}","edition":"domestic","#),
                )
            })
            .collect();
        fs::write(temp.events(), lines.join("\n") + "\n").unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let state = temp.state();
                let events = temp.events();
                thread::spawn(move || {
                    barrier.wait();
                    active_limits_at(&state, &events, BEFORE_RESET)
                })
            })
            .collect();
        for handle in handles {
            let result = handle.join().expect("poll thread");
            assert_eq!(result.len(), 12);
        }
        let cached: State =
            serde_json::from_str(&fs::read_to_string(temp.state()).unwrap()).unwrap();
        assert_eq!(cached.events.len(), 12);
    }

    #[test]
    fn parses_official_progress_response() {
        let response = json!({
            "code": 0,
            "data": {"models": [
                {"model": "deepseek-v4.1-flash", "status": "pending_auth", "percent": 100, "reset_at": 1798851667},
                {"model": "hy4.1-flash", "status": "normal", "percent": 6, "reset_at": 1798851763},
                {"model": "no-reset", "status": "normal", "percent": 10, "reset_at": 0}
            ]}
        });
        let quotas = parse_progress_models(&response);
        assert_eq!(quotas.len(), 3);
        assert_eq!(quotas[0].model, "deepseek-v4.1-flash");
        assert_eq!(quotas[0].reset_at_ms, 1_798_851_667_000);
        assert_eq!(quotas[2].reset_at_ms, 0);
    }

    #[test]
    fn converts_used_percent_to_remaining() {
        let normal = ProgressQuota {
            model: "hy4.1-flash".to_string(),
            status: "normal".to_string(),
            percent: Some(64),
            reset_at_ms: 1_798_851_763_000,
            shared_models: Vec::new(),
        };
        assert_eq!(remain_percent(&normal), 36);
        let exhausted = ProgressQuota {
            status: "pending_auth".to_string(),
            percent: Some(100),
            ..normal.clone()
        };
        assert_eq!(remain_percent(&exhausted), 0);
        let empty = ProgressQuota {
            percent: None,
            ..normal
        };
        assert_eq!(remain_percent(&empty), 100);
    }

    #[test]
    fn parse_progress_models_keeps_status_percent_and_shared_models() {
        let response = json!({
            "code": 0,
            "data": { "models": [
                { "model": "hy4.1-flash", "status": "normal", "percent": 6, "reset_at": 1798851763 },
                { "model": "deepseek-v4.1-flash", "status": "pending_auth", "percent": 100, "reset_at": 1798851667, "shared_models": ["deepseek-v4.1-flash-free"] },
                { "model": "glm-5.3-flash", "status": "normal", "percent": 0, "reset_at": 0 }
            ] }
        });
        let parsed = parse_progress_models(&response);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].status, "normal");
        assert_eq!(parsed[0].percent, Some(6));
        assert_eq!(parsed[0].reset_at_ms, 1_798_851_763_000);
        assert_eq!(parsed[1].status, "pending_auth");
        assert_eq!(parsed[1].shared_models, vec!["deepseek-v4.1-flash-free"]);
        assert_eq!(parsed[2].reset_at_ms, 0);
    }

    #[test]
    fn attributes_unconfirmed_entry_only_to_unique_reset_match() {
        let entry = RateLimitEntry {
            model: "deepseek-v4.1-flash".to_string(),
            reset_at: 1_798_851_667_000,
            uid: None,
            edition: None,
            confirmed: false,
        };
        let first = (
            "u1".to_string(),
            Edition::Domestic,
            vec![ProgressQuota {
                model: "deepseek-v4.1-flash".to_string(),
                status: "pending_auth".to_string(),
                percent: Some(100),
                reset_at_ms: 1_798_851_667_000,
                shared_models: Vec::new(),
            }],
        );
        let resolved = attribute_unconfirmed(&[entry.clone()], &[first.clone()]);
        assert!(resolved[0].confirmed);
        assert_eq!(resolved[0].uid.as_deref(), Some("u1"));
        assert_eq!(resolved[0].edition.as_deref(), Some("domestic"));

        let second = (
            "u2".to_string(),
            Edition::Domestic,
            vec![ProgressQuota {
                model: "deepseek-v4.1-flash".to_string(),
                status: "normal".to_string(),
                percent: Some(6),
                reset_at_ms: 1_798_851_667_000 + 1000,
                shared_models: Vec::new(),
            }],
        );
        let ambiguous = attribute_unconfirmed(&[entry.clone()], &[first, second]);
        assert!(!ambiguous[0].confirmed);
        assert_eq!(ambiguous[0].uid, None);
    }

    #[test]
    fn probe_gate_allows_first_probe_and_throttles_followups() {
        assert!(probe_gate());
        assert!(!probe_gate());
    }

    #[test]
    fn persist_confirmed_ownership_to_state() {
        let temp = TempDir::new("ownership");
        let legacy = serde_json::json!({
            "offset": 0,
            "events": [{
                "model": "deepseek-v4.1-flash",
                "resetAt": 1_798_851_667_000_i64,
                "confirmed": false
            }]
        });
        fs::write(temp.state(), serde_json::to_string(&legacy).unwrap()).unwrap();
        let resolved = vec![RateLimitEntry {
            model: "deepseek-v4.1-flash".to_string(),
            reset_at: 1_798_851_667_000,
            uid: Some("u1".to_string()),
            edition: Some("domestic".to_string()),
            confirmed: true,
        }];
        apply_confirmed_ownership(&temp.state(), &resolved);
        let cached: State =
            serde_json::from_str(&fs::read_to_string(temp.state()).unwrap()).unwrap();
        assert_eq!(cached.events.len(), 1);
        assert!(cached.events[0].confirmed);
        assert_eq!(cached.events[0].uid.as_deref(), Some("u1"));
    }
}
